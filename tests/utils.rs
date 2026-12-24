use lopdf::{Document, IncrementalDocument, Object, Result, Stream, dictionary};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::Write;
use std::path::Path;

#[allow(dead_code)]
pub fn load_document<P>(path: P) -> Result<Document>
where
    P: AsRef<Path> + Display,
{
    #[cfg(feature = "async")]
    let doc = tokio::runtime::Runtime::new()?.block_on(async move {
        Document::load(&path)
            .await
            .unwrap_or_else(|_| panic!("Failed to load {}", path))
    });
    #[cfg(not(feature = "async"))]
    let doc = Document::load(path)?;

    Ok(doc)
}

#[allow(dead_code)]
pub fn load_incremental_document<P>(path: P) -> Result<IncrementalDocument>
where
    P: AsRef<Path> + Display,
{
    #[cfg(feature = "async")]
    let doc = tokio::runtime::Runtime::new()?.block_on(async move {
        IncrementalDocument::load(&path)
            .await
            .unwrap_or_else(|_| panic!("Failed to load {}", path))
    });
    #[cfg(not(feature = "async"))]
    let doc = IncrementalDocument::load(path)?;

    Ok(doc)
}

#[allow(dead_code)]
pub fn stream_body(stream: &Stream) -> Vec<u8> {
    let mut body = format!("{:?}\nstream\n", stream.dict).into_bytes();
    body.extend_from_slice(&stream.content);
    body.extend_from_slice(b"\nendstream");
    body
}

/// Uncompressed cross-reference stream PDF with root object 1. Returns the PDF and the
/// uncompressed xref byte count (which counts against a shared decompression budget).
#[allow(dead_code)]
pub fn pdf_with_xref_stream(
    normal_bodies: &[(u32, Vec<u8>)], xref_id: u32, compressed: &BTreeMap<u32, (u32, u16)>,
) -> (Vec<u8>, usize) {
    let size = normal_bodies
        .iter()
        .map(|(id, _)| *id)
        .chain(compressed.keys().copied())
        .chain([xref_id])
        .max()
        .unwrap_or(0)
        + 1;
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = BTreeMap::new();
    for (number, body) in normal_bodies {
        offsets.insert(*number, pdf.len());
        writeln!(pdf, "{number} 0 obj").unwrap();
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    offsets.insert(xref_id, xref_offset);
    let mut xref_data = Vec::with_capacity(size as usize * 7);
    for number in 0..size {
        if number == 0 {
            xref_data.extend_from_slice(&[0, 0, 0, 0, 0, 255, 255]);
        } else if let Some(&(container, index)) = compressed.get(&number) {
            xref_data.push(2);
            xref_data.extend_from_slice(&container.to_be_bytes());
            xref_data.extend_from_slice(&index.to_be_bytes());
        } else if let Some(&offset) = offsets.get(&number) {
            xref_data.push(1);
            xref_data.extend_from_slice(&(offset as u32).to_be_bytes());
            xref_data.extend_from_slice(&0u16.to_be_bytes());
        } else {
            xref_data.extend_from_slice(&[0; 7]);
        }
    }
    let xref_len = xref_data.len();
    let xref_dict = dictionary! {
        "Type" => "XRef", "Size" => i64::from(size), "W" => vec![1.into(), 4.into(), 2.into()],
        "Root" => Object::Reference((1, 0)), "Length" => xref_len as i64,
    };
    let xref_stream = Stream::new(xref_dict, xref_data);
    writeln!(pdf, "{xref_id} 0 obj").unwrap();
    pdf.extend_from_slice(&stream_body(&xref_stream));
    write!(pdf, "\nendobj\nstartxref\n{xref_offset}\n%%EOF\n").unwrap();
    (pdf, xref_len)
}

/// Classic-xref PDF with explicitly numbered bodies and optional free object numbers.
#[allow(dead_code)]
pub fn numbered_pdf(bodies: &[(u32, Vec<u8>)], free_ids: &[u32]) -> Vec<u8> {
    let max_id = bodies
        .iter()
        .map(|(number, _)| *number)
        .chain(free_ids.iter().copied())
        .max()
        .unwrap_or(0);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = BTreeMap::new();
    for (number, body) in bodies {
        offsets.insert(*number, pdf.len());
        writeln!(pdf, "{number} 0 obj").unwrap();
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 {}", max_id + 1).unwrap();
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for number in 1..=max_id {
        match offsets.get(&number) {
            Some(offset) if !free_ids.contains(&number) => writeln!(pdf, "{offset:010} 00000 n ").unwrap(),
            _ => pdf.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    write!(
        pdf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        max_id + 1
    )
    .unwrap();
    pdf
}
