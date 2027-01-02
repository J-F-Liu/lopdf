//! Inline Images Parser
//!
//! The essential part here covers the detection of the image data, since in ISO 32000-1 8.9.7
//! "Inline Images" no length entry is provided. This module handles the inline image operations
//! BI, ID and EI as one BI operator together with the dictionary and un-decoded stream.
use super::{Dictionary, NomResult, Object, ParserInput, Stream, content_space, eol, inner_dictionary, is_whitespace};
use crate::{Error, Result};
use nom::Parser;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_while_m_n};
use nom::combinator::cut;
use nom::combinator::{map, opt};
use nom::error::{ErrorKind, ParseError};
use nom::sequence::{pair, preceded};
use std::cell::Cell;
use std::collections::HashMap;

/// The end-of-data markers last searched for in one content stream, so that images without a
/// marker of their own don't each search the rest of the stream.
#[derive(Default)]
pub(crate) struct EodSearches {
    ascii_hex: EodSearch,
    ascii85: EodSearch,
    run_length: RunLengthWalks,
}

/// Where earlier RunLengthDecode walks passed, and where they ended. Positions are counted
/// from the end of the stream, and the end is `None` without an end-of-data marker.
type RunLengthWalks = HashMap<usize, Option<usize>>;

/// A walk records one position in this many, so a later walk which joins it stops soon.
const RUN_LENGTH_SAMPLE: usize = 64;

/// Positions are counted from the end of the stream.
#[derive(Clone, Copy, Default)]
struct EodSearch {
    /// Where the marker's first byte was found, or 0 if it was not.
    found: usize,
    /// Where the search started.
    start: usize,
    /// Where the marker ends, if it is complete.
    end: Option<usize>,
}

pub(crate) fn inline_image_parser<'a>(
    input: ParserInput<'a>, searches: &Cell<EodSearches>,
) -> NomResult<'a, (Vec<Object>, String)> {
    preceded(
        pair(tag(&b"BI"[..]), content_space),
        cut(|input: ParserInput<'a>| inline_image(input, searches)),
    )
    .parse(input)
}

fn dict_get_with_abbr<'a>(dict: &'a Dictionary, key_abbr: &[u8], key: &[u8]) -> Option<&'a Object> {
    dict.get(key_abbr).or_else(|_| dict.get(key)).ok()
}

fn inline_image<'a>(input: ParserInput<'a>, searches: &Cell<EodSearches>) -> NomResult<'a, (Vec<Object>, String)> {
    let (input, dict) = inner_dictionary(crate::reader::MAX_NESTING_DEPTH, None).parse(input)?;
    let (input, _) = pair(tag(&b"ID"[..]), inline_image_data_separator).parse(input)?;
    match data_length(input, &dict, searches) {
        Ok(length) => {
            let after_input = &input[length..];
            if let Some(rest) = (content_space, tag(&b"EI"[..]), content_space)
                .parse(after_input)
                .ok()
                .map(|(rest, _)| rest)
            {
                let stream = image_stream(dict, input[..length].to_vec());
                return Ok((rest, (vec![Object::Stream(stream)], String::from("BI"))));
            }
            // If EI does not follow the data, this searches the end of the inline image.
            if let Some((missing_rest, rest)) = search_end_of_inline_image(after_input) {
                log::warn!("Inline image data longer than computed withelp of the dict, adding the missing rest.");
                let stream = image_stream(dict, input[..length + missing_rest].to_vec());
                return Ok((rest, (vec![Object::Stream(stream)], String::from("BI"))));
            }
            log::warn!("Inline image data shorter than resolved by its dictionary");
            data_up_to_ei(input, dict)
        }
        Err(e) => {
            log::warn!("Inline image data length not resolved, reading up to EI: {e}");
            data_up_to_ei(input, dict)
        }
    }
}

/// Keep the image with its data up to `EI` when its length cannot be worked out from the
/// dictionary, e.g. for a colour space named in the page resources or a CCITTFax filter, so that
/// `Content::encode` writes the image back instead of a bare `BI` operator.
fn data_up_to_ei(input: ParserInput, dict: Dictionary) -> NomResult<(Vec<Object>, String)> {
    let (end, rest) = search_end_of_inline_image(input)
        .ok_or_else(|| nom::Err::Failure(nom::error::Error::from_error_kind(input, ErrorKind::Fail)))?;
    let stream = image_stream(dict, input[..end].to_vec());
    Ok((rest, (vec![Object::Stream(stream)], String::from("BI"))))
}

/// Drop the abbreviated source length; `Stream::new` sets the actual `/Length`.
fn image_stream(mut dict: Dictionary, content: Vec<u8>) -> Stream {
    dict.remove(b"L");
    Stream::new(dict, content)
}

// EI surrounded by whitespace
fn search_end_of_inline_image(input: ParserInput) -> Option<(usize, ParserInput)> {
    let i = input.windows(3).enumerate().position(|(i, w)| {
        is_whitespace(w[0]) && w[1..] == *b"EI" && input.get(i + 3).is_none_or(|&c| is_whitespace(c))
    })?;
    let (rest, _) = content_space(&input[i + 3..]).ok()?;
    Some((i, rest))
}

// Resolves the length of the data between ID and EI.
fn data_length(input: ParserInput, dict: &Dictionary, searches: &Cell<EodSearches>) -> Result<usize> {
    let filter = match dict_get_with_abbr(dict, b"F", b"Filter") {
        None => None,
        Some(Object::Name(filter)) => Some(filter.as_slice()),
        Some(Object::Array(filters)) => match filters.first() {
            // An empty array applies no filters.
            None => None,
            Some(filter) => Some(filter.as_name()?),
        },
        Some(obj) => {
            log::warn!("Filter must be either a Name or an Array.");
            return Err(Error::ObjectType {
                expected: "Name or Array",
                found: obj.enum_variant(),
            });
        }
    };

    let decode_parms = |index: usize| match dict_get_with_abbr(dict, b"DP", b"DecodeParms") {
        Some(Object::Dictionary(parms)) if index == 0 => Some(parms),
        Some(Object::Array(parms)) => parms.get(index).and_then(|p| p.as_dict().ok()),
        _ => None,
    };

    let length = match filter {
        // No filter provided
        None => unfiltered_length(dict),
        Some(filter) => match filter {
            b"ASCIIHexDecode" | b"AHx" => ascii_hex_length(input, searches),
            b"ASCII85Decode" | b"A85" => ascii85_length(input, searches),
            b"LZWDecode" | b"LZW" => lzw_length(input, decode_parms(0)),
            b"FlateDecode" | b"Fl" => flate_length(input),
            b"RunLengthDecode" | b"RL" => run_length_length(input, searches),
            b"DCTDecode" | b"DCT" => dct_length(input),
            b"CCITTFaxDecode" | b"CCF" => {
                return Err(Error::Unimplemented(
                    "CCITTFax filter on inline image data is unsupported",
                ));
            }
            _ => {
                log::warn!("Unknown filter for inline images");
                return Err(Error::InvalidInlineImage(String::from("Unknown inline image filter")));
            }
        },
    }?;

    if length > input.len() {
        return Err(crate::error::ParseError::EndOfInput.into());
    }
    Ok(length)
}

/// The single white-space character between `ID` and the image data (ISO 32000-2, 8.9.7),
/// with a CR LF pair read as one end-of-line. White space after it is image data: a gray
/// level of 32 is a space byte.
fn inline_image_data_separator(input: ParserInput) -> NomResult<()> {
    map(opt(alt((eol, take_while_m_n(1, 1, is_whitespace)))), |_| ()).parse(input)
}

fn unfiltered_length(dict: &Dictionary) -> Result<usize> {
    let dict_get_size = |abbr: &[u8], key: &[u8]| -> Result<usize> {
        usize::try_from(
            dict_get_with_abbr(dict, abbr, key)
                .ok_or_else(|| Error::InvalidInlineImage(String::from("dimension entry missing in inline image")))?
                .as_i64()?,
        )
        .map_err(|_| Error::InvalidInlineImage(String::from("dimension is negative in inline image")))
    };

    // See ISO 32000-1 Table 89 for key value definitions of image dictionary entries.
    // Width and height are required
    let width = dict_get_size(b"W", b"Width")?;
    let height = dict_get_size(b"H", b"Height")?;

    // Optional boolean with default value false.
    let is_mask = match dict_get_with_abbr(dict, b"IM", b"ImageMask") {
        None => false,
        Some(Object::Boolean(is_mask)) => *is_mask,
        Some(_) => {
            return Err(Error::InvalidInlineImage(String::from(
                "Image mask of an inline image must be a boolean",
            )));
        }
    };

    let bits_per_component = match dict_get_with_abbr(dict, b"BPC", b"BitsPerComponent") {
        None if is_mask => 1,
        Some(obj) => usize::try_from(obj.as_i64()?)?,
        _ => {
            log::warn!("Bits per component is not provided in inline image.");
            return Err(Error::InvalidInlineImage(String::from(
                "Bits per component is not provided in inline image",
            )));
        }
    };

    let components = if is_mask {
        1
    } else {
        match dict_get_with_abbr(dict, b"CS", b"ColorSpace") {
            Some(Object::Array(array)) if matches!(array.first().map(Object::as_name), Some(Ok(b"Indexed" | b"I"))) => {
                // No hard error if base colorspace, hival or lookup type is not ISO spec conform.
                1
            }
            Some(Object::Name(name)) => match name.as_slice() {
                b"DeviceGray" | b"G" => 1,
                b"DeviceRGB" | b"RGB" => 3,
                b"DeviceCMYK" | b"CMYK" => 4,
                b"Pattern" => {
                    log::warn!("Pattern colorspace is not allowed in inline images");
                    return Err(Error::InvalidInlineImage(String::from(
                        "Pattern colorspace is not allowed in inline images",
                    )));
                }
                _name => {
                    log::warn!(
                        "Colorspace name lookup in resource dictionary for inline images is not yet implemented"
                    );
                    return Err(Error::Unimplemented(
                        "Colorspace name lookup in resource dictionary for inline images is not yet implemented",
                    ));
                }
            },
            _ => {
                return Err(Error::InvalidInlineImage(String::from(
                    "Missing colorspace in inline image",
                )));
            }
        }
    };

    bits_per_component
        .checked_mul(components)
        .and_then(|bits_per_pixel| bits_per_pixel.checked_mul(width))
        .and_then(|bits_per_row| bits_per_row.div_ceil(8).checked_mul(height))
        .ok_or_else(|| Error::InvalidInlineImage(String::from("image size out of range")))
}

// ASCII Hex Decode Filter ISO 32000-1 7.4.2 with EOD '>'
fn ascii_hex_length(input: &[u8], searches: &Cell<EodSearches>) -> Result<usize> {
    let mut all = searches.take();
    let length = marker_length(input, &mut all.ascii_hex, b'>', |_| Some(0));
    searches.set(all);
    length
        .ok_or_else(|| Error::InvalidInlineImage(String::from("ASCIIHex inline image data has no end-of-data marker")))
}

// ASCII85 Decode Filter ISO 32000-1, 7.4.3 with EOD '~>'. White-space characters are ignored.
fn ascii85_length(input: &[u8], searches: &Cell<EodSearches>) -> Result<usize> {
    let mut all = searches.take();
    let length = marker_length(input, &mut all.ascii85, b'~', |rest| {
        let space = rest.iter().take_while(|&&c| is_whitespace(c)).count();
        (rest.get(space) == Some(&b'>')).then_some(space + 1)
    });
    searches.set(all);
    length.ok_or_else(|| Error::InvalidInlineImage(String::from("ASCII85 inline image data has no end-of-data marker")))
}

/// Length of `input` up to the end of the marker that starts with its first `first` byte.
/// `complete` returns how much of the marker follows that byte, or `None` if it is not one.
fn marker_length(
    input: &[u8], last: &mut EodSearch, first: u8, complete: impl Fn(&[u8]) -> Option<usize>,
) -> Option<usize> {
    // The last search also answers for every start between its own and the byte it found.
    if !(last.found..=last.start).contains(&input.len()) {
        let found = input.iter().position(|&c| c == first);
        let end = found.and_then(|i| Some(input.len() - (i + 1 + complete(&input[i + 1..])?)));
        *last = EodSearch {
            found: found.map_or(0, |i| input.len() - i),
            start: input.len(),
            end,
        };
    }
    last.end.map(|end| input.len() - end)
}

/// LZW Decode Filter ISO 32000-1 7.4.4 with EOD 257.
fn lzw_length(data: &[u8], decode_parms: Option<&Dictionary>) -> Result<usize> {
    use weezl::{BitOrder, LzwStatus, decode::Decoder};

    let err = Error::InvalidInlineImage(String::from("LZW inline image data length could not be evaluated"));

    let early_change = decode_parms
        .and_then(|p| p.get(b"EarlyChange").ok())
        .and_then(|p| p.as_i64().ok())
        .is_none_or(|v| v != 0);

    let mut decoder = if early_change {
        Decoder::with_tiff_size_switch(BitOrder::Msb, 8)
    } else {
        Decoder::new(BitOrder::Msb, 8)
    };

    let mut sink = [0u8; 8192];
    let mut produced = 0u64;
    for i in 0..data.len() {
        let mut input = &data[i..=i];
        loop {
            let result = decoder.decode_bytes(input, &mut sink);

            input = &input[result.consumed_in..];
            produced += result.consumed_out as u64;

            // In inline images section in ISO 32000-1 it stands, that inline images should be < 4KB.
            // So this limit is far away from that.
            if produced > crate::DEFAULT_MAX_DECOMPRESSED_SIZE as u64 {
                return Err(err);
            }

            match result
                .status
                .map_err(|_| Error::InvalidInlineImage(String::from("Lzw status in inline image has an error")))?
            {
                LzwStatus::Done => return Ok(i + 1),
                LzwStatus::Ok if result.consumed_out == sink.len() => continue,
                _ if input.is_empty() => break,
                LzwStatus::NoProgress => return Err(err),
                LzwStatus::Ok => {}
            }
        }
    }
    Err(err)
}

/// Flate Decode Filter ISO 32000-1 7.4.4
fn flate_length(data: &[u8]) -> Result<usize> {
    use flate2::{Decompress, FlushDecompress, Status};

    let mut decompress = Decompress::new(true);
    let mut sink = [0u8; 8192];

    loop {
        let consumed = usize::try_from(decompress.total_in())
            .map_err(|_| Error::InvalidInlineImage(String::from("Flate decode decompress total in is negative")))?;
        let produced = decompress.total_out();

        let status = decompress
            .decompress(
                data.get(consumed..).ok_or_else(|| {
                    Error::InvalidInlineImage(String::from("Flate decode data could not be consumed"))
                })?,
                &mut sink,
                FlushDecompress::None,
            )
            .map_err(|_| Error::InvalidInlineImage(String::from("Flate decode image data can not be parsed.")))?;

        match status {
            Status::StreamEnd => {
                return usize::try_from(decompress.total_in())
                    .map_err(|_| Error::InvalidInlineImage(String::from("Flate decode decompress")));
            }
            _ if decompress.total_out() > crate::DEFAULT_MAX_DECOMPRESSED_SIZE as u64 => {
                return Err(Error::InvalidInlineImage(String::from(
                    "Flate decode image data length could not be resolved.",
                )));
            }
            _ if decompress.total_in() as usize == consumed && decompress.total_out() == produced => {
                return Err(Error::InvalidInlineImage(String::from(
                    "Flate decode image data length could not be resolved.",
                )));
            }
            _ => {}
        }
    }
}

/// RunLengthDecode Filter ISO 32000-1 7.4.5
fn run_length_length(input: &[u8], searches: &Cell<EodSearches>) -> Result<usize> {
    let mut all = searches.take();
    let length = run_length_walk(input, &mut all.run_length);
    searches.set(all);
    length.ok_or_else(|| Error::InvalidInlineImage(String::from("Run length inline image data could not be resolved")))
}

/// Length of `input` up to the end of the 128 byte which ends the data.
fn run_length_walk(input: &[u8], walks: &mut RunLengthWalks) -> Option<usize> {
    let mut i = 0usize;
    let mut steps = 0usize;
    let mut passed = Vec::new();
    // Where the marker ends, counted from the end of the stream.
    let end = loop {
        let position = input.len().checked_sub(i)?;
        if let Some(&end) = walks.get(&position) {
            break end;
        }
        if steps.is_multiple_of(RUN_LENGTH_SAMPLE) {
            passed.push(position);
        }
        steps += 1;
        match input.get(i) {
            None => break None,
            Some(128) => break Some(position - 1),
            Some(&length @ 0..=127) => i += usize::from(length) + 2,
            Some(_) => i += 2,
        }
        if i > input.len() {
            break None;
        }
    };
    walks.extend(passed.into_iter().map(|position| (position, end)));
    end.map(|end| input.len() - end)
}

/// DCTDecode Filter ISO 32000-1 7.4.8
fn dct_length(data: &[u8]) -> Result<usize> {
    let err = || Error::InvalidInlineImage(String::from("DCT inline image length could not be calculated"));

    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(err());
    }
    let mut i = 2usize;
    loop {
        if *data.get(i).ok_or_else(err)? != 0xFF {
            return Err(err());
        }
        while *data.get(i).ok_or_else(err)? == 0xFF {
            i += 1;
        }
        let marker = data[i];
        i += 1;
        match marker {
            // EOI
            0xD9 => return Ok(i),
            0x01 | 0xD0..=0xD7 => {}
            0x00 | 0xD8 => return Err(err()),
            _ => {
                let length = usize::from(u16::from_be_bytes([
                    *data.get(i).ok_or_else(err)?,
                    *data.get(i + 1).ok_or_else(err)?,
                ]));
                if length < 2 {
                    return Err(err());
                }
                i = i.checked_add(length).ok_or_else(err)?;
                if marker == 0xDA {
                    loop {
                        i += data
                            .get(i..)
                            .ok_or_else(err)?
                            .iter()
                            .position(|&c| c == 0xFF)
                            .ok_or_else(err)?;
                        match *data.get(i + 1).ok_or_else(err)? {
                            0x00 | 0xD0..=0xD7 => i += 2,
                            0xFF => i += 1,
                            _ => break,
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{content, content_strict};
    use super::*;

    fn test_span(s: &'_ [u8]) -> ParserInput<'_> {
        s
    }

    fn zlib(data: &[u8], level: flate2::Compression) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), level);
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn inline_image_content(dict: &str, data: &[u8], after: &[u8]) -> Vec<u8> {
        let mut input = format!("q BI {dict} ID ").into_bytes();
        input.extend_from_slice(data);
        input.extend_from_slice(after);
        input
    }

    #[test]
    fn inline_image_unknown_colorspace_skipped() {
        // Inline image with an unrecognized colorspace ("ICCBased" is not handled).
        // The parser should skip it and still parse the surrounding operations.
        let input = b"q 100 100 moveto
BI /W 2 /H 2 /CS /ICCBased /BPC 8
ID
\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00
EI
(Hello) Tj Q";
        let out = content(test_span(input)).unwrap();
        // Should have: q, moveto, BI (kept up to EI), Tj, Q = 5 operations
        let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
        assert!(ops.contains(&"q"), "missing q, got: {:?}", ops);
        assert!(ops.contains(&"Tj"), "missing Tj, got: {:?}", ops);
        assert!(ops.contains(&"Q"), "missing Q, got: {:?}", ops);
    }

    #[test]
    fn inline_image_with_invalid_dimensions_skipped() {
        // Negative dimensions or a byte count that doesn't fit in usize must not overflow.
        for dims in [
            &b"/W -1 /H 1 /BPC 8"[..],
            b"/W 4294967296 /H 4294967296 /BPC 8",
            b"/W 1 /H 1 /BPC 9223372036854775807",
        ] {
            let mut input = b"q BI ".to_vec();
            input.extend_from_slice(dims);
            input.extend_from_slice(b" /CS /DeviceRGB ID \x00\x00\x00 EI (Hello) Tj Q");
            let out = content(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, vec!["q", "BI", "Tj", "Q"]);
            // The image is kept with its data up to EI.
            match out.operations[1].operands.as_slice() {
                [Object::Stream(image)] => assert_eq!(image.content, b"\x00\x00\x00"),
                operands => panic!("expected the image as a stream, got {operands:?}"),
            }
        }
    }

    #[test]
    fn inline_image_skipped_to_ei_after_any_white_space() {
        // Filters aren't decoded yet, so the data of an image with one is read up to EI.
        // Any white-space character can delimit EI, and the stream can end right after it.
        for (end, expected) in [
            (&b"\tEI\tQ"[..], &["q", "BI", "Q"][..]),
            (b"\x0cEI\x00Q", &["q", "BI", "Q"]),
            (b" EI", &["q", "BI"]),
        ] {
            let mut input = b"q BI /W 1 /H 1 /BPC 8 /CS /G /F /CCF ID 00>".to_vec();
            input.extend_from_slice(end);
            let out = content_strict(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, expected, "stream: {:?}", String::from_utf8_lossy(&input));
        }
    }

    #[test]
    fn inline_image() {
        let _ = env_logger::try_init();
        let input = b"BI /W 4 /H 4 /CS /RGB /BPC 8
ID
00000z0z00zzz00z0zzz0zzzEI aazazaazzzaazazzzazzz
EI";
        let out = super::inline_image_parser(test_span(input), &Default::default())
            .unwrap()
            .1;
        assert_eq!(&out.1, "BI");
        assert_eq!(
            &out.0[0].as_stream().unwrap().content,
            b"00000z0z00zzz00z0zzz0zzzEI aazazaazzzaazazzzazzz"
        )
    }

    #[test]
    fn inline_image_abbreviated_color_spaces() {
        // 2x1 images using the abbreviated colour space names allowed in inline images.
        for (color_space, data) in [
            (&b"/G"[..], &b"\x00\xff"[..]),
            (b"/RGB", b"\x00\x00\x00\xff\xff\xff"),
            (b"/CMYK", b"\x00\x00\x00\x00\xff\xff\xff\xff"),
            (b"[/I /RGB 1 <000000FFFFFF>]", b"\x00\x01"),
            (b"[/Indexed /DeviceRGB 1 <000000FFFFFF>]", b"\x00\x01"),
        ] {
            let mut input = b"q BI /W 2 /H 1 /BPC 8 /CS ".to_vec();
            input.extend_from_slice(color_space);
            input.extend_from_slice(b" ID ");
            input.extend_from_slice(data);
            input.extend_from_slice(b" EI Q");
            let out = content(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, vec!["q", "BI", "Q"]);
            let image = out.operations[1].operands[0].as_stream().unwrap();
            assert_eq!(image.content, data);
        }
    }

    #[test]
    fn inline_image_mask_without_bits_per_component() {
        // A 9x2 image mask: one bit per sample, each row padded to two bytes.
        for image_mask in [&b"/IM true"[..], b"/ImageMask true"] {
            let mut input = b"q BI ".to_vec();
            input.extend_from_slice(image_mask);
            input.extend_from_slice(b" /W 9 /H 2 ID \x80\x00\xff\x80 EI Q");
            let out = content(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, vec!["q", "BI", "Q"]);
            let image = out.operations[1].operands[0].as_stream().unwrap();
            assert_eq!(image.content, b"\x80\x00\xff\x80");
        }
    }

    #[test]
    fn inline_image_data_starting_with_white_space() {
        // A 3x1 gray image whose three pixels have level 32, i.e. space bytes. Only the
        // first white-space character after ID separates it from the data.
        let input = b"q\rBI\r/CS/DeviceGray/W 3/H 1/BPC 8\rID\r   \nEI\rQ\r";
        let out = content_strict(test_span(input)).unwrap();
        let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
        assert_eq!(ops, vec!["q", "BI", "Q"]);
        assert_eq!(&out.operations[1].operands[0].as_stream().unwrap().content, b"   ");
    }

    #[test]
    fn inline_image_data_after_crlf() {
        // A CR LF after ID is one end-of-line, so the data starts after the LF.
        let input = b"BI /CS /DeviceGray /W 2 /H 1 /BPC 8 ID\r\n\n\x80\nEI";
        let out = super::inline_image_parser(test_span(input), &Default::default())
            .unwrap()
            .1;
        assert_eq!(&out.0[0].as_stream().unwrap().content, b"\n\x80");
    }

    #[test]
    fn all_inline_image_bytes_before_ei_kept_as_data() {
        // A 2x1 gray image with one byte more than the data length resolvers calculates.
        // It should not fail, instead it should return the data.
        let input = b"q BI /W 2 /H 1 /BPC 8 /CS /G ID \x00\xff\x7f EI Q";
        let out = content_strict(test_span(input)).unwrap();
        let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
        assert_eq!(ops, vec!["q", "BI", "Q"]);
        let image = out.operations[1].operands[0].as_stream().unwrap();
        assert_eq!(image.content, b"\x00\xff\x7f");
        assert_eq!(image.dict.get(b"Length").unwrap().as_i64().unwrap(), 3);
    }

    #[test]
    fn inline_image_without_ei_fails() {
        let input = b"q BI /W 2 /H 1 /BPC 8 /CS /G ID \x00\xff\x7f Q";
        assert!(content_strict(test_span(input)).is_err());
    }

    #[test]
    fn ascii_hex_and_ascii85_length() {
        assert_eq!(
            ascii_hex_length(
                &[104, 101, 108, 108, 111, 32, 119, 111, 114, 108, 100, 62],
                &Default::default()
            )
            .unwrap(),
            12
        );
        assert!(ascii_hex_length(b"01234", &Default::default()).is_err());
        assert_eq!(
            ascii85_length(b"Ci=9'Aftf/+CQC&Df9G7@rc\"\"AH~>", &Default::default()).unwrap(),
            29
        );
        assert_eq!(ascii85_length(b"abc~ \n>", &Default::default()).unwrap(), 7);
        // No non whitespace between ~ and > allowed.
        assert!(ascii85_length(b"z!!~x >", &Default::default()).is_err());
        assert!(ascii85_length(b"z!!~     x >", &Default::default()).is_err());
    }

    #[test]
    fn ascii_hex_inline_image() {
        let input = b"q BI /W 1 /H 1 /BPC 1 /CS /G /F /AHx ID 31> EI Q";
        assert!(content_strict(test_span(input)).is_ok());
    }

    #[test]
    fn ascii_85_inline_image() {
        let input = b"q BI /W 1 /H 1 /BPC 1 /CS /G /F /A85 ID 0`~> EI Q";
        assert!(content_strict(test_span(input)).is_ok());
    }

    #[test]
    fn inline_image_lzw() {
        // "hello world" as an 11x1 gray image, LZW-encoded, followed by a space, EI and Q.
        let mut input = b"q BI /W 11 /H 1 /BPC 8 /CS /G /F /LZW ID ".to_vec();
        let data = b"\x80\x1a\x0c\xa6\xc3\x61\xbc\x40\x77\x37\x9c\x8d\x86\x48\x08";
        input.extend_from_slice(data);
        input.extend_from_slice(b" EI Q");
        let out = content_strict(test_span(&input)).unwrap();
        let image = out.operations[1].operands[0].as_stream().unwrap();
        assert_eq!(image.content, data);
    }

    #[test]
    fn inline_image_flate_data_containing_ei() {
        let pixels = b"\x80 EI Q\n".repeat(10);
        let data = zlib(&pixels, flate2::Compression::none());
        for dict in [
            "/W 10 /H 7 /BPC 8 /CS /G /F /Fl",
            "/W 10 /H 7 /BPC 8 /CS /G /Filter /FlateDecode",
        ] {
            let input = inline_image_content(dict, &data, b"\nEI Q");
            let out = content_strict(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, vec!["q", "BI", "Q"], "{dict}");
            assert_eq!(
                out.operations[1].operands[0].as_stream().unwrap().content,
                data,
                "{dict}"
            );
        }
    }

    #[test]
    fn inline_image_flate_with_predictor() {
        let data = zlib(&[0; 110], flate2::Compression::default());
        let dict = "/W 10 /H 10 /BPC 8 /CS /G /F /Fl /DP << /Predictor 15 /Columns 10 >>";
        let input = inline_image_content(dict, &data, b" EI Q");
        let out = content_strict(test_span(&input)).unwrap();
        assert_eq!(out.operations[1].operands[0].as_stream().unwrap().content, data);
    }

    #[test]
    fn inline_image_run_length() {
        let data = b"\x04\x80 EI \xfe\x41\x80";
        let input = inline_image_content("/W 8 /H 1 /BPC 8 /CS /G /F /RL", data, b" EI Q");
        let out = content_strict(test_span(&input)).unwrap();
        assert_eq!(out.operations[1].operands[0].as_stream().unwrap().content, data);
    }

    #[test]
    fn inline_image_dct() {
        let data = include_bytes!("../../assets/pdf_icon.jpg");
        for dict in [
            "/W 800 /H 450 /BPC 8 /CS /RGB /F /DCT",
            "/W 800 /H 450 /BPC 8 /CS /DeviceRGB /Filter [/DCTDecode]",
        ] {
            let input = inline_image_content(dict, data, b"\nEI Q");
            let out = content_strict(test_span(&input)).unwrap();
            let ops: Vec<&str> = out.operations.iter().map(|o| o.operator.as_str()).collect();
            assert_eq!(ops, vec!["q", "BI", "Q"], "{dict}");
            assert_eq!(
                out.operations[1].operands[0].as_stream().unwrap().content,
                data,
                "{dict}"
            );
        }
    }

    #[test]
    fn inline_images_without_end_of_data_marker_decode_in_linear_time() {
        // Searching the rest of the stream for each image would take minutes here.
        for filter in ["AHx", "A85"] {
            for tail in ["", "0>", "0~>", "~"] {
                let image = format!("BI /F /{filter} ID 0\nEI\n");
                let mut input = image.repeat(100_000).into_bytes();
                input.extend_from_slice(tail.as_bytes());
                let start = std::time::Instant::now();
                let decoded = content(test_span(&input));
                assert!(
                    start.elapsed().as_secs() < 30,
                    "{filter} {tail:?}: {:?}",
                    start.elapsed()
                );
                assert_eq!(decoded.unwrap().operations.len(), 100_000, "{filter} {tail:?}");
            }
        }
    }

    #[test]
    fn end_of_data_marker_is_searched_again_after_it_is_passed() {
        // No marker of its own, a `~` that ends nothing, then two images that have one.
        let input = b"BI /F /A85 ID ab EI BI /F /A85 ID c~d EI BI /F /A85 ID e EI f~> EI BI /F /A85 ID g EI h~ > EI";
        let expected: [&[u8]; 4] = [b"ab", b"c~d", b"e EI f~>", b"g EI h~ >"];
        let collected = crate::parser::ContentOperations::new(input)
            .collect::<crate::Result<Vec<_>>>()
            .unwrap();
        for operations in [content_strict(test_span(input)).unwrap().operations, collected] {
            let data: Vec<_> = operations
                .iter()
                .map(|operation| operation.operands[0].as_stream().unwrap().content.as_slice())
                .collect();
            assert_eq!(data, expected);
        }
    }

    #[test]
    fn run_length_walks_shared_between_images_match_separate_walks() {
        fn walk_alone(input: &[u8]) -> Option<usize> {
            run_length_walk(input, &mut RunLengthWalks::new())
        }
        // A pseudo-random stream with rare end-of-data markers, and one without any.
        let mut state = 1u32;
        let mut random = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        };
        for marker_every in [0, 700] {
            let mut stream: Vec<u8> = (0..4000)
                .map(|_| random())
                .map(|b| if b == 128 { 129 } else { b })
                .collect();
            if marker_every > 0 {
                stream.iter_mut().step_by(marker_every).for_each(|b| *b = 128);
            }
            // Every start, forward, as images follow each other in a content stream.
            let mut walks = RunLengthWalks::new();
            for start in 0..=stream.len() {
                let input = &stream[start..];
                assert_eq!(run_length_walk(input, &mut walks), walk_alone(input), "start {start}");
            }
        }
    }
}
