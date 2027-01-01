pub mod cmap;
mod differences;
mod glyphnames;
mod mappings;

pub use self::differences::Differences;
pub use self::glyphnames::Glyph;
pub use self::mappings::*;
use crate::Error;
use crate::Result;
use cmap::ToUnicodeCMap;
use encoding_rs::UTF_16BE;
use log::debug;

pub fn bytes_to_string(encoding: &CodedCharacterSet, bytes: &[u8], out: &mut String) -> Result<()> {
    for b in bytes {
        let Some(g) = encoding.get(*b as usize).copied().flatten() else {
            continue;
        };

        for ch in char::decode_utf16([g.utf16_code_unit()]).flatten() {
            out.push(ch);
        }
    }

    Ok(())
}

pub fn string_to_bytes(encoding: &CodedCharacterSet, text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_to_bytes(encoding, text, &mut out);
    out
}

pub fn write_to_bytes(encoding: &CodedCharacterSet, text: &str, out: &mut Vec<u8>) {
    for c in text.encode_utf16() {
        let g = Glyph::from_utf16_code_unit(c);

        let Some(n) = encoding.iter().position(|glyph| glyph.is_some_and(|f| f == g)) else {
            continue;
        };

        out.push(n as u8);
    }
}

/// The predefined CMaps whose character codes are Unicode values (ISO 32000-1:2008, 9.7.5.2,
/// Table 118): names containing "UCS2" use UCS-2 and names containing "UTF16" use UTF-16BE,
/// so both are decoded as UTF-16BE.
const UNICODE_PREDEFINED_CMAPS: &[&[u8]] = &[
    b"UniGB-UCS2-H",
    b"UniGB-UCS2-V",
    b"UniGB-UTF16-H",
    b"UniGB-UTF16-V",
    b"UniCNS-UCS2-H",
    b"UniCNS-UCS2-V",
    b"UniCNS-UTF16-H",
    b"UniCNS-UTF16-V",
    b"UniJIS-UCS2-H",
    b"UniJIS-UCS2-V",
    b"UniJIS-UCS2-HW-H",
    b"UniJIS-UCS2-HW-V",
    b"UniJIS-UTF16-H",
    b"UniJIS-UTF16-V",
    b"UniKS-UCS2-H",
    b"UniKS-UCS2-V",
    b"UniKS-UTF16-H",
    b"UniKS-UTF16-V",
];

/// The legacy multi-byte charset whose codes a predefined CJK CMap reads (ISO 32000-1,
/// Table 118), for CMaps whose character codes are that charset's byte sequences.
/// Decoding the codes with the charset gives the text a font with such a CMap shows
/// when it has no `/ToUnicode` CMap. Vertical (`-V`) CMaps use the same codes.
fn legacy_cjk_cmap_charset(name: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let base = name.strip_suffix(b"-H").or_else(|| name.strip_suffix(b"-V"))?;
    match base {
        b"GB-EUC" | b"GBpc-EUC" | b"GBK-EUC" | b"GBKp-EUC" => Some(encoding_rs::GBK),
        b"GBK2K" => Some(encoding_rs::GB18030),
        b"B5pc" | b"HKscs-B5" | b"ETen-B5" | b"ETenms-B5" => Some(encoding_rs::BIG5),
        b"EUC" => Some(encoding_rs::EUC_JP),
        b"83pv-RKSJ" | b"90ms-RKSJ" | b"90msp-RKSJ" | b"90pv-RKSJ" | b"Add-RKSJ" => Some(encoding_rs::SHIFT_JIS),
        b"KSC-EUC" | b"KSCms-UHC" | b"KSCms-UHC-HW" | b"KSCpc-EUC" => Some(encoding_rs::EUC_KR),
        _ => None,
    }
}

/// Whether the codes of a predefined CMap are those of JIS X 0208 (ISO 32000-1, Table 118): two
/// bytes, which EUC-JP writes with the high bit set. TeX uses these CMaps for Japanese fonts.
fn is_jis_cmap(name: &[u8]) -> bool {
    matches!(name, b"H" | b"V")
}

/// Encode text in JIS X 0208 codes, skipping characters it cannot represent.
fn encode_jis_cmap_text(text: &str, out: &mut Vec<u8>) {
    let mut buffer = [0u8; 4];
    for ch in text.chars() {
        // EUC-JP also has ASCII, in one byte, and half-width katakana, after a byte of 0x8E.
        match *encoding_rs::EUC_JP.encode(ch.encode_utf8(&mut buffer)).0 {
            [first, second] if first >= 0xA1 => out.extend([first & 0x7F, second & 0x7F]),
            _ => log::warn!("Skipping character {ch:?} not in JIS X 0208"),
        }
    }
}

/// Encode text in the decoding charset, skipping characters it cannot represent.
fn encode_legacy_cjk_cmap_text(charset: &'static encoding_rs::Encoding, text: &str, out: &mut Vec<u8>) {
    use encoding_rs::EncoderResult;

    let mut encoder = charset.new_encoder();
    let mut input = text;
    let mut buffer = [0u8; 1024];
    loop {
        let (result, read, written) = encoder.encode_from_utf8_without_replacement(input, &mut buffer, true);
        out.extend_from_slice(&buffer[..written]);
        input = &input[read..];
        match result {
            EncoderResult::InputEmpty => break,
            EncoderResult::OutputFull => continue,
            EncoderResult::Unmappable(ch) => log::warn!("Skipping character {ch:?} not in legacy CJK encoding"),
        }
    }
}

pub enum Encoding<'a> {
    OneByteEncoding(&'a CodedCharacterSet),
    SimpleEncoding(&'a [u8]),
    UnicodeMapEncoding(ToUnicodeCMap),
    Differences(Differences<'a>),
}

impl std::fmt::Debug for Encoding<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // UnicodeCMap and Bytes encoding ommitted to not bloat debug log
            Self::OneByteEncoding(_arg0) => f.debug_tuple("OneByteEncoding").finish(),
            Self::SimpleEncoding(arg0) => f.debug_tuple("SimpleEncoding").field(arg0).finish(),
            Self::UnicodeMapEncoding(_arg0) => f.debug_tuple("UnicodeMapEncoding").finish(),
            Self::Differences(_arg0) => f.debug_tuple("Differences").finish(),
        }
    }
}

impl Encoding<'_> {
    pub fn bytes_to_string(&self, bytes: &[u8]) -> Result<String> {
        let mut out = String::new();
        self.write_to_string(bytes, &mut out)?;
        Ok(out)
    }

    pub fn write_to_string(&self, bytes: &[u8], out: &mut String) -> Result<()> {
        match self {
            Self::OneByteEncoding(map) => {
                bytes_to_string(map, bytes, out)?;
                Ok(())
            }
            Self::SimpleEncoding(name) if UNICODE_PREDEFINED_CMAPS.contains(name) => {
                out.push_str(UTF_16BE.decode(bytes).0.as_ref());
                Ok(())
            }
            Self::UnicodeMapEncoding(unicode_map) => {
                let mut output_bytes = Vec::new();

                // source codes can have a variadic length from 1 to 4 bytes
                let mut bytes_in_considered_code = 0u8;
                let mut considered_source_code = 0u32;
                for byte in bytes {
                    if bytes_in_considered_code == 4 {
                        let mut value = unicode_map.get_or_replacement_char(considered_source_code, 4);
                        considered_source_code = 0;
                        bytes_in_considered_code = 0;
                        output_bytes.append(&mut value);
                    }
                    bytes_in_considered_code += 1;
                    considered_source_code = considered_source_code * 256 + *byte as u32;
                    if let Some(mut value) =
                        unicode_map.get_for_decoding(considered_source_code, bytes_in_considered_code)
                    {
                        considered_source_code = 0;
                        bytes_in_considered_code = 0;
                        output_bytes.append(&mut value);
                    }
                }
                if bytes_in_considered_code > 0 {
                    let mut value =
                        unicode_map.get_or_replacement_char(considered_source_code, bytes_in_considered_code);
                    output_bytes.append(&mut value);
                }
                let utf16_str: Vec<u8> = output_bytes
                    .iter()
                    .flat_map(|it| [(it / 256) as u8, (it % 256) as u8])
                    .collect();

                out.push_str(UTF_16BE.decode(&utf16_str).0.as_ref());
                Ok(())
            }
            Self::SimpleEncoding(b"WinAnsiEncoding") => {
                bytes_to_string(&WIN_ANSI_ENCODING, bytes, out)?;
                Ok(())
            }
            Self::SimpleEncoding(name) if is_jis_cmap(name) => {
                let bytes: Vec<u8> = bytes.iter().map(|byte| byte | 0x80).collect();
                out.push_str(encoding_rs::EUC_JP.decode_without_bom_handling(&bytes).0.as_ref());
                Ok(())
            }
            Self::SimpleEncoding(name) => match legacy_cjk_cmap_charset(name) {
                Some(charset) => {
                    out.push_str(charset.decode_without_bom_handling(bytes).0.as_ref());
                    Ok(())
                }
                None => Err(Error::CharacterEncoding),
            },
            Self::Differences(differences) => differences.bytes_to_string(bytes, out),
        }
    }

    pub fn string_to_bytes(&self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.write_to_bytes(text, &mut bytes);
        bytes
    }

    pub fn write_to_bytes(&self, text: &str, out: &mut Vec<u8>) {
        match self {
            Self::OneByteEncoding(map) => write_to_bytes(map, text, out),
            Self::SimpleEncoding(b"UniGB-UCS2-H") | Self::SimpleEncoding(b"UniGB-UTF16-H") => {
                encode_utf16_be(text, out)
            }
            Self::SimpleEncoding(b"WinAnsiEncoding") => write_to_bytes(&WIN_ANSI_ENCODING, text, out),
            Self::UnicodeMapEncoding(unicode_map) => {
                for c in text.chars() {
                    let current_unicode_seq: Vec<u16> = c.encode_utf16(&mut [0u16; 2]).to_vec();

                    if let Some(entries) = unicode_map.get_source_codes_for_unicode(&current_unicode_seq) {
                        if let Some(entry) = entries.first() {
                            // TODO: Add logic to pick the best entry if multiple
                            let mut bytes_for_code = Vec::new();
                            let val = entry.source_code;
                            match entry.code_len {
                                1 => bytes_for_code.push(val as u8),
                                2 => bytes_for_code.extend_from_slice(&(val as u16).to_be_bytes()),
                                3 => {
                                    bytes_for_code.push((val >> 16) as u8);
                                    bytes_for_code.push((val >> 8) as u8);
                                    bytes_for_code.push(val as u8);
                                }
                                4 => bytes_for_code.extend_from_slice(&val.to_be_bytes()),
                                _ => { /* Should not happen */ }
                            }
                            out.extend(bytes_for_code);
                        } else {
                            // No specific entry, handle as unmappable
                            log::warn!(
                                "Unicode sequence {current_unicode_seq:04X?} found in map but no entries, skipping."
                            );
                        }
                    } else {
                        // Character or sequence not found in CMap
                        log::warn!(
                            "Unicode sequence {current_unicode_seq:04X?} not found in ToUnicode CMap, skipping."
                        );
                    }
                }
            }
            Self::SimpleEncoding(name) if is_jis_cmap(name) => encode_jis_cmap_text(text, out),
            Self::SimpleEncoding(name) => {
                if let Some(charset) = legacy_cjk_cmap_charset(name) {
                    encode_legacy_cjk_cmap_text(charset, text, out);
                } else {
                    debug!("Unknown encoding used to encode text {self:?}");
                    out.extend_from_slice(text.as_bytes());
                }
            }
            Self::Differences(differences) => {
                differences.string_to_bytes(text, out);
            }
        }
    }
}

/// Encodes the given `str` to UTF-16BE.
/// The recommended way to encode text strings, as it supports all of
/// unicode and all major PDF readers support it.
pub fn encode_utf16_be(text: &str, out: &mut Vec<u8>) {
    // Prepend BOM to the mark string as UTF-16BE encoded.
    let bom_be: [u8; 2] = [0xFE, 0xFF];
    out.extend_from_slice(&bom_be);
    out.extend(text.encode_utf16().flat_map(|b| b.to_be_bytes()));
}

/// Encodes the given `str` to UTF-8. This method of encoding text strings
/// is first specified in PDF2.0 and reader support is still lacking
/// (notably, Adobe Acrobat Reader doesn't support it at the time of writing).
/// Thus, using it is **NOT RECOMMENDED**.
pub fn encode_utf8(text: &str) -> Vec<u8> {
    // Prepend BOM to the mark string as UTF-8 encoded.
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend(text.bytes());
    bytes
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn unicode_with_2byte_code_does_not_convert_single_bytes() {
        let mut cmap = ToUnicodeCMap::new();

        cmap.put(0x0000, 0x0002, 2, cmap::BfRangeTarget::UTF16CodePoint { offset: 0 });
        cmap.put(0x0024, 0x0025, 2, cmap::BfRangeTarget::UTF16CodePoint { offset: 0 });

        let bytes: [u8; 2] = [0x00, 0x24];

        let result = Encoding::UnicodeMapEncoding(cmap).bytes_to_string(&bytes);

        assert_eq!(result.unwrap(), "\u{0024}");
    }

    #[test]
    fn unicode_predefined_cmaps_decode_as_utf16_be() {
        // Every name in ISO 32000-1 Table 118 that contains "UCS2" or "UTF16".
        let names: [&[u8]; 18] = [
            b"UniGB-UCS2-H",
            b"UniGB-UCS2-V",
            b"UniGB-UTF16-H",
            b"UniGB-UTF16-V",
            b"UniCNS-UCS2-H",
            b"UniCNS-UCS2-V",
            b"UniCNS-UTF16-H",
            b"UniCNS-UTF16-V",
            b"UniJIS-UCS2-H",
            b"UniJIS-UCS2-V",
            b"UniJIS-UCS2-HW-H",
            b"UniJIS-UCS2-HW-V",
            b"UniJIS-UTF16-H",
            b"UniJIS-UTF16-V",
            b"UniKS-UCS2-H",
            b"UniKS-UCS2-V",
            b"UniKS-UTF16-H",
            b"UniKS-UTF16-V",
        ];
        for name in names {
            let decoded = Encoding::SimpleEncoding(name).bytes_to_string(&[0x30, 0x42, 0xAC, 0x00]);
            assert_eq!(decoded.unwrap(), "あ가", "{}", String::from_utf8_lossy(name));
        }
    }

    #[test]
    fn unicode_predefined_utf16_cmap_decodes_surrogate_pairs() {
        // U+2000B, a CJK Extension B character, as a UTF-16BE surrogate pair.
        let decoded = Encoding::SimpleEncoding(b"UniJIS-UTF16-V").bytes_to_string(&[0xD8, 0x40, 0xDC, 0x0B]);
        assert_eq!(decoded.unwrap(), "\u{2000B}");
    }

    #[test]
    fn legacy_cjk_predefined_cmaps_decode_with_their_charset() {
        let cases: [(&[u8], &[u8], &str); 10] = [
            (b"KSCms-UHC-H", &[0xC7, 0xD1, 0xB1, 0xDB, 0x41], "한글A"),
            (b"KSC-EUC-V", &[0xB0, 0xA1], "가"),
            (b"90ms-RKSJ-H", &[0x82, 0xA0, 0x41], "あA"),
            (b"EUC-H", &[0xA4, 0xA2], "あ"),
            (b"GBK-EUC-H", &[0xD6, 0xD0, 0xCE, 0xC4], "中文"),
            (b"GBK2K-H", &[0xD6, 0xD0], "中"),
            (b"B5pc-H", &[0xA4, 0xA4, 0xA4, 0xE5], "中文"),
            (b"ETen-B5-V", &[0xA4, 0xA4], "中"),
            (b"H", &[0x46, 0x7C, 0x4B, 0x5C, 0x24, 0x4E, 0x21, 0x23], "日本の。"),
            (b"V", &[0x25, 0x46, 0x23, 0x41], "テＡ"),
        ];
        for (name, bytes, expected) in cases {
            let encoding = Encoding::SimpleEncoding(name);
            let decoded = encoding.bytes_to_string(bytes);
            assert_eq!(decoded.unwrap(), expected, "{}", String::from_utf8_lossy(name));
            assert_eq!(
                encoding.string_to_bytes(expected),
                bytes,
                "{}",
                String::from_utf8_lossy(name)
            );
        }
    }

    #[test]
    fn legacy_cjk_predefined_cmaps_skip_unmappable_characters_on_encode() {
        let encoding = Encoding::SimpleEncoding(b"KSCms-UHC-H");
        let bytes = encoding.string_to_bytes("한😀글");
        assert_eq!(encoding.bytes_to_string(&bytes).unwrap(), "한글");

        // JIS X 0208 has neither ASCII nor half-width katakana.
        let bytes = Encoding::SimpleEncoding(b"H").string_to_bytes("日a😀ｱ本");
        assert_eq!(bytes, [0x46, 0x7C, 0x4B, 0x5C]);
    }

    #[test]
    fn other_non_unicode_predefined_cmaps_are_still_unsupported() {
        // The CNS-EUC (EUC-TW) CMaps have no decoder here.
        for name in [b"CNS-EUC-H".as_slice(), b"CNS-EUC-V"] {
            let decoded = Encoding::SimpleEncoding(name).bytes_to_string(&[0x30, 0x22]);
            assert!(
                matches!(decoded, Err(Error::CharacterEncoding)),
                "{}",
                String::from_utf8_lossy(name)
            );
        }
    }

    #[test]
    fn winansi_bytes_to_string() {
        // 0xe9 = é in WinAnsi, 0xfc = ü, 0xdf = ß
        let bytes = [0x41, 0xe9, 0x42, 0xfc, 0xdf]; // AéBüß
        let result = Encoding::SimpleEncoding(b"WinAnsiEncoding")
            .bytes_to_string(&bytes)
            .expect("WinAnsi decode should succeed");
        assert_eq!(result, "AéBüß");
    }

    #[test]
    fn winansi_string_to_bytes() {
        let text = "Sébastien 0,019€ ü ÄÖÜ ß";
        let bytes = Encoding::SimpleEncoding(b"WinAnsiEncoding").string_to_bytes(text);
        // Round-trip: decode the bytes back via the same encoding
        let decoded = Encoding::OneByteEncoding(&WIN_ANSI_ENCODING)
            .bytes_to_string(&bytes)
            .expect("WinAnsi decode should succeed");
        assert_eq!(decoded, text);
    }
}
