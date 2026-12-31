use crate::parser;
use crate::reader::ObjectCounter;
use crate::writer::{Style, Writer};
use crate::{Document, Error, Object, ObjectId, Result, Stream};
use std::collections::BTreeMap;
use std::num::TryFromIntError;
use std::str::FromStr;

use log::warn;
#[cfg(feature = "rayon")]
use rayon::prelude::*;

/// With the `rayon` feature, an object stream with fewer members is parsed on
/// the calling thread unless that thread is one of rayon's workers. Outside
/// the pool, handing a small stream to it costs more than it saves, as for a
/// small document in `Reader`. Inside, splitting is cheap and lets idle
/// workers share a stream that the rest of a parallel load waits for.
#[cfg(feature = "rayon")]
const MIN_PARALLEL_OBJECTS: usize = 32;

#[derive(Debug)]
pub struct ObjectStream {
    pub objects: BTreeMap<ObjectId, Object>,
    max_objects: usize,
    compression_level: u32,
}

#[derive(Debug, Clone)]
pub struct ObjectStreamBuilder {
    max_objects: usize,
    compression_level: u32,
}

#[derive(Debug, Clone)]
pub struct ObjectStreamConfig {
    /// Maximum objects per stream. The writer caps this at 65,536.
    pub max_objects_per_stream: usize,
    /// Compression level (0-9, 0 = no compression). Applies to object streams
    /// and to the cross-reference stream of a save with options.
    pub compression_level: u32,
}

impl Default for ObjectStreamConfig {
    fn default() -> Self {
        Self {
            max_objects_per_stream: 100,
            compression_level: 6,
        }
    }
}

impl ObjectStream {
    /// Parse an existing object stream without modifying its encoded content or
    /// filter dictionary.
    ///
    /// This decodes the stream without any size limit. For untrusted input,
    /// prefer [`ObjectStream::new_with_limit`] to guard against decompression
    /// bombs.
    pub fn new(stream: &Stream) -> Result<ObjectStream> {
        Self::new_with_limit(stream, None)
    }

    /// Parse an existing object stream without modifying it, rejecting the
    /// decoded content if it would exceed `max_decompressed_size` bytes. `None`
    /// means no limit (the behavior of [`ObjectStream::new`]).
    pub fn new_with_limit(stream: &Stream, max_decompressed_size: Option<usize>) -> Result<ObjectStream> {
        let content = match max_decompressed_size {
            // Object streams are decoded while the document is loaded, so
            // enforcing the limit here bounds the memory a single stream can use.
            Some(max) => stream.get_plain_content_with_limit(max)?,
            None => stream.get_plain_content()?,
        };
        Self::from_decoded(stream, &content, None, true)
    }

    /// Parse the decoded `content` of `stream`, counting each member, and each object
    /// inside one, against `budget`.
    ///
    /// `may_split` allows rayon's pool to share the work. Pass `false` when other jobs of the
    /// pool can wait for the result: a worker that waits for its share runs other jobs in the
    /// meantime, and one of those could then wait for this very worker.
    #[cfg_attr(not(feature = "rayon"), allow(unused_variables))]
    pub(crate) fn from_decoded(
        stream: &Stream, content: &[u8], budget: Option<&ObjectCounter>, may_split: bool,
    ) -> Result<ObjectStream> {
        if content.is_empty() {
            return Ok(ObjectStream {
                objects: BTreeMap::new(),
                max_objects: 100,
                compression_level: 6,
            });
        }

        let first_offset = stream
            .dict
            .get(b"First")
            .and_then(Object::as_i64)?
            .try_into()
            .map_err(|e: TryFromIntError| Error::NumericCast(e.to_string()))?;
        let index_block = content.get(..first_offset).ok_or(Error::InvalidOffset(first_offset))?;

        let numbers_str = std::str::from_utf8(index_block).map_err(|e| Error::InvalidObjectStream(e.to_string()))?;
        // A comment is white space, and runs to the end of its line.
        let numbers = numbers_str
            .split(['\r', '\n'])
            .flat_map(|line| line.split('%').next().unwrap_or_default().split_whitespace())
            .map(|number| u32::from_str(number).ok());
        // Each pair of numbers names a member. Stop reading them once they name more members
        // than the budget has room for, before the list itself grows with the input.
        let numbers: Vec<_> = match budget {
            Some(counter) => {
                let room = counter.remaining().saturating_mul(2).saturating_add(1);
                let numbers: Vec<_> = numbers.take(room.saturating_add(1)).collect();
                if numbers.len() > room {
                    return Err(counter.refuse());
                }
                numbers
            }
            None => numbers.collect(),
        };
        let len = numbers.len() / 2 * 2; // Ensure only pairs.

        let n = stream.dict.get(b"N").and_then(Object::as_i64)?;
        if numbers.len().try_into().ok() != n.checked_mul(2) {
            warn!("object stream: the object stream dictionary specifies a wrong number of objects")
        }

        let mut offset_and_ids = numbers[..len]
            .chunks(2)
            .filter_map(|chunk| chunk[0].zip(chunk[1]).map(|(id, offset)| (offset as usize, id)))
            .collect::<Vec<_>>();

        // Dedup objects by offset
        offset_and_ids.sort_unstable();
        offset_and_ids.dedup_by_key(|(offset, _)| *offset);

        let obj_filter_map = |&(offset, id): &(usize, u32)| {
            let offset = first_offset.saturating_add(offset);
            if offset >= content.len() {
                warn!("out-of-bounds offset in object stream");
                return None;
            }
            // Skip white space and comments before the object, such as the newlines some PDFs
            // emit there and the comment that qpdf writes in QDF files.
            let (rest, ()) = parser::space(&content[offset..]).ok()?;
            if rest.is_empty() {
                warn!("only whitespace after offset in object stream");
                return None;
            }
            let object = parser::direct_object(rest, budget)?;

            Some(((id, 0), object))
        };

        #[cfg(feature = "rayon")]
        let objects = if may_split && (len / 2 >= MIN_PARALLEL_OBJECTS || rayon::current_thread_index().is_some()) {
            offset_and_ids.par_iter().filter_map(obj_filter_map).collect()
        } else {
            offset_and_ids.iter().filter_map(obj_filter_map).collect()
        };
        #[cfg(not(feature = "rayon"))]
        let objects = offset_and_ids.iter().filter_map(obj_filter_map).collect();

        // A member that passed the limit failed to parse and was skipped like a malformed one.
        if let Some(counter) = budget
            && counter.exceeded()
        {
            return Err(counter.limit_error());
        }

        Ok(ObjectStream {
            objects,
            max_objects: 100,
            compression_level: 6,
        })
    }

    /// Create a builder for constructing new object streams
    pub fn builder() -> ObjectStreamBuilder {
        ObjectStreamBuilder {
            max_objects: 100,
            compression_level: 6,
        }
    }

    /// Add an object to the stream
    pub fn add_object(&mut self, id: ObjectId, obj: Object) -> Result<()> {
        // Check if object can be added to stream
        if matches!(obj, Object::Stream(_)) {
            return Err(Error::InvalidObjectStream(
                "Stream objects cannot be stored in object streams".into(),
            ));
        }

        // Check capacity
        if self.objects.len() >= self.max_objects {
            return Err(Error::InvalidObjectStream(format!(
                "Object stream has reached maximum capacity of {} objects",
                self.max_objects
            )));
        }

        self.objects.insert(id, obj);
        Ok(())
    }

    /// Get the number of objects in the stream
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// The members in id order, each paired with its serialization: an object
    /// stream stores them sorted, and both the offset table and the body walk
    /// them in that order. The order comes from [`Self::sorted_object_ids`], so
    /// the body and the cross-reference indices cannot drift apart.
    fn sorted_serializations(&self, style: Style) -> Result<Vec<(ObjectId, Vec<u8>)>> {
        let members: Vec<(ObjectId, &Object)> = self
            .sorted_object_ids()
            .into_iter()
            .map(|id| (id, &self.objects[&id]))
            .collect();
        Self::serializations(&members, style)
    }

    /// `members`, in the order given, each paired with its serialization.
    fn serializations(members: &[(ObjectId, &Object)], style: Style) -> Result<Vec<(ObjectId, Vec<u8>)>> {
        members
            .iter()
            .map(|&(id, object)| {
                let mut bytes = Vec::new();
                Writer::write_styled_object(&mut bytes, object, style)?;
                Ok((id, bytes))
            })
            .collect()
    }

    /// The contained object ids in the order [`Self::build_stream_content`]
    /// writes them, so a caller recording cross-reference entries can assign
    /// each object the index it actually occupies in the stream. This is the
    /// single source of that order.
    pub(crate) fn sorted_object_ids(&self) -> Vec<ObjectId> {
        let mut ids: Vec<ObjectId> = self.objects.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// The `N M N M ...` header of object numbers and their offsets from the
    /// start of the body, which the `/First` entry records the length of.
    fn offset_table(members: &[(ObjectId, Vec<u8>)]) -> String {
        let mut entries = Vec::with_capacity(members.len());
        let mut current_offset = 0;

        for ((obj_num, _gen), bytes) in members {
            entries.push(format!("{obj_num} {current_offset}"));
            // +1 for the space separator written after each object
            current_offset += bytes.len() + 1;
        }

        // Joined with spaces and a trailing space, so the body starts on a
        // fresh token.
        entries.join(" ") + " "
    }

    /// Build the stream content in the format required by PDF spec
    pub fn build_stream_content(&self) -> Result<Vec<u8>> {
        self.build_body(Style::default()).map(|(content, _)| content)
    }

    /// The object stream body — the offset table followed by the serialized
    /// objects — together with the `/First` offset, which is where the table
    /// ends. Both are needed to build the stream, so they are produced together
    /// rather than by serializing the members twice.
    fn build_body(&self, style: Style) -> Result<(Vec<u8>, usize)> {
        if self.objects.is_empty() {
            return Ok((Vec::new(), 0));
        }
        Self::body_of(self.sorted_serializations(style)?)
    }

    /// The body and `/First` offset of an object stream holding `members` in this order.
    fn body_of(members: Vec<(ObjectId, Vec<u8>)>) -> Result<(Vec<u8>, usize)> {
        let table = Self::offset_table(&members);
        let first_offset = table.len();

        let mut content = Vec::new();
        content.extend_from_slice(table.as_bytes());

        for (_, bytes) in &members {
            content.extend_from_slice(bytes);
            content.push(b' '); // Space separator between objects
        }

        Ok((content, first_offset))
    }

    /// Convert to a Stream object ready for insertion into a PDF
    pub fn to_stream_object(&self) -> Result<Stream> {
        self.to_styled_stream_object(Style::default())
    }

    /// [`Self::to_stream_object`] with the members serialized in the layout that `style` asks
    /// for, as a save with [`crate::SaveOptions::ascii`] or [`crate::SaveOptions::pretty`]
    /// writes them.
    pub(crate) fn to_styled_stream_object(&self, style: Style) -> Result<Stream> {
        let (content, first_offset) = self.build_body(style)?;
        Self::stream_of(content, first_offset, self.objects.len(), self.compression_level)
    }

    /// The object stream holding `members` (in this order, which must be the id order) as
    /// [`Self::to_styled_stream_object`] builds it, serialized from the objects where they are
    /// instead of from copies held by an [`ObjectStream`].
    pub(crate) fn styled_stream_of(
        members: &[(ObjectId, &Object)], compression_level: u32, style: Style,
    ) -> Result<Stream> {
        if members.is_empty() {
            return Self::stream_of(Vec::new(), 0, 0, compression_level);
        }
        let (content, first_offset) = Self::body_of(Self::serializations(members, style)?)?;
        Self::stream_of(content, first_offset, members.len(), compression_level)
    }

    fn stream_of(content: Vec<u8>, first_offset: usize, count: usize, compression_level: u32) -> Result<Stream> {
        let dict = dictionary! {
            "Type" => "ObjStm",
            "N" => count as i64,
            "First" => first_offset as i64,
        };

        let mut stream = Stream::new(dict, content);

        // Apply compression - object streams should always be compressed
        if compression_level > 0 {
            let compressed = crate::object::zlib_compress(&stream.content, compression_level)?;
            stream.dict.set("Filter", "FlateDecode");
            stream.set_content(compressed);
        }

        Ok(stream)
    }

    /// Check if an object can be compressed into an object stream
    pub fn can_be_compressed(id: ObjectId, obj: &Object, doc: &Document) -> bool {
        // Rule 1: Stream objects cannot be compressed
        if matches!(obj, Object::Stream(_)) {
            return false;
        }

        // Rule 2: Objects with non-zero generation cannot be compressed
        if id.1 != 0 {
            return false;
        }

        // Rule 3: Only encryption dictionary cannot be compressed from trailer references
        if let Ok(Object::Reference(encrypt_ref)) = doc.trailer.get(b"Encrypt")
            && id == *encrypt_ref
        {
            return false;
        }

        // Rule 4: Specific object types that cannot be compressed
        if let Object::Dictionary(dict) = obj
            && let Ok(type_obj) = dict.get(b"Type")
            && let Ok(type_name) = type_obj.as_name()
        {
            match type_name {
                // Cross-reference streams and object streams cannot be compressed
                b"XRef" => return false,
                b"ObjStm" => return false,

                // Catalog can only be excluded in linearized PDFs
                b"Catalog" if Self::is_linearized(doc) => {
                    return false;
                }
                b"Catalog" => {}

                // Page, Pages, and all other types CAN be compressed
                _ => {}
            }
        }

        // Default: Allow compression
        true
    }

    /// Check if a PDF document is linearized
    fn is_linearized(doc: &Document) -> bool {
        // In a linearized PDF the first object is a linearization dictionary; we just look for
        // any object with a /Linearized entry.
        for obj in doc.objects.values() {
            if let Object::Dictionary(dict) = obj
                && dict.has(b"Linearized")
            {
                return true;
            }
        }
        false
    }
}

impl ObjectStreamBuilder {
    /// Set the maximum number of objects per stream
    pub fn max_objects(mut self, max: usize) -> Self {
        self.max_objects = max;
        self
    }

    /// Set the compression level (0-9)
    pub fn compression_level(mut self, level: u32) -> Self {
        self.compression_level = level;
        self
    }

    /// Build the ObjectStream
    pub fn build(self) -> ObjectStream {
        ObjectStream {
            objects: BTreeMap::new(),
            max_objects: self.max_objects,
            compression_level: self.compression_level,
        }
    }

    /// Get the current max_objects setting
    pub fn get_max_objects(&self) -> usize {
        self.max_objects
    }

    /// Get the current compression_level setting
    pub fn get_compression_level(&self) -> u32 {
        self.compression_level
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::ZlibEncoder};

    use crate::{Document, LoadOptions, Object};

    // Verify: https://github.com/J-F-Liu/lopdf/security/advisories/GHSA-9m8p-vcxv-fcwq
    #[test]
    fn test_malicious_offset_in_obj_stream() {
        let mut index_part = String::new();
        for id in 10..310 {
            index_part.push_str(&format!("{id} 0 "));
        }
        let first = index_part.len();

        let mut body = index_part.into_bytes();
        body.push(b'(');
        body.extend(std::iter::repeat_n(b'A', 30_000));
        body.push(b')');
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&body).unwrap();
        let compressed = enc.finish().unwrap();

        let mut stm = Vec::new();
        stm.extend_from_slice(
            format!(
                "<< /Type /ObjStm /N 300 /First {first} /Filter /FlateDecode /Length {} >>\nstream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        stm.extend_from_slice(&compressed);
        stm.extend_from_slice(b"\nendstream");

        let objs: Vec<(u32, Vec<u8>)> = vec![
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R >>".to_vec()),
            (4, stm),
        ];

        let mut pdf = b"%PDF-1.5\n".to_vec();
        let mut offsets = Vec::new();
        for (id, data) in &objs {
            offsets.push((*id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(data);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref_start = pdf.len();
        pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for (_, off) in &offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n").as_bytes(),
        );

        let limit = 65_536;
        let opts = LoadOptions {
            strict: true,
            max_decompressed_size: Some(limit),
            ..Default::default()
        };

        let doc = Document::load_mem_with_options(&pdf, opts).unwrap();
        let materialized: usize = (10..310)
            .filter_map(|id| doc.get_object((id, 0)).ok())
            .filter_map(|o| match o {
                Object::String(s, _) => Some(s.len()),
                _ => None,
            })
            .sum();
        println!(
            "PDF={}B, limit={}B, materialized={}B ({:.1}x limit)",
            pdf.len(),
            limit,
            materialized,
            materialized as f64 / limit as f64
        );
        assert_eq!(materialized, 30_000);
    }
}
