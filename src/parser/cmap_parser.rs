use crate::cmap_section::{ArrayOfTargetStrings, CMapParseError, CMapSection, CodeLen, SourceCode, SourceRangeMapping};
use crate::parser::{NomError, NomResult, ParserInput, hex_char, is_regular, space};
use nom::Parser;
use nom::branch::alt;
pub use nom::bytes::complete::tag;
use nom::bytes::complete::{take, take_till, take_while1};
use nom::combinator::{map, map_opt, opt, rest};
use nom::multi::{many_m_n, many_till, many0, many1};
use nom::sequence::{pair, preceded, separated_pair, terminated};
use nom::{character::complete::digit1, sequence::delimited};

impl<E> From<nom::Err<E>> for CMapParseError {
    fn from(err: nom::Err<E>) -> Self {
        match err {
            nom::Err::Incomplete(_) => CMapParseError::Incomplete,
            // normally nom::Err::Error is a recoverable error, but CMapParseError is the return type
            // so we assume that there are no more parsing branches to check
            nom::Err::Failure(_) | nom::Err::Error(_) => CMapParseError::Error,
        }
    }
}

pub(crate) fn parse(stream_content: ParserInput) -> Result<Vec<CMapSection>, CMapParseError> {
    let (_, sections) = cmap_stream(stream_content)?;
    let has_mappings = sections
        .iter()
        .any(|section| !matches!(section, CMapSection::CsRange(_)));
    // A CMap that maps codes only to CIDs, such as a copy of Identity-H, is not a ToUnicode CMap.
    if !has_mappings && stream_content.windows(8).any(|word| word == b"begincid") {
        return Err(CMapParseError::Error);
    }
    Ok(sections)
}

// A CMap is a PostScript program, and producers write what surrounds its mappings in many ways:
// InDesign leaves out the `/` of a key, LuaMetaTeX puts a key and its value on two lines, others
// leave out a `def` or the whole preamble. None of it maps a code, so skip every token that does
// not start a section.
fn cmap_stream(input: ParserInput) -> NomResult<Vec<CMapSection>> {
    let section = alt((codespace_range_section, bf_char_section, bf_range_section));
    preceded(space, many1(map(many_till(token, section), |(_, section)| section))).parse(input)
}

/// A name, an operator, a string or a single delimiter, and the white space and comments after it.
fn token(input: ParserInput) -> NomResult<()> {
    let word = map((opt(tag("/")), take_while1(is_regular)), |_| ());
    // A string without its `)` must not take the sections with it.
    let string = map((tag("("), take_till(|byte| b")\r\n".contains(&byte))), |_| ());
    // `space` leaves a comment only if no end-of-line marker follows, so it is the last token.
    let last_comment = map((tag("%"), rest), |_| ());
    let delimiter = map(take(1usize), |_| ());
    terminated(alt((word, string, last_comment, delimiter)), space).parse(input)
}

/// The section `name`. It ends at the first line that `lines` cannot read, which is normally its
/// `end` operator.
fn section<'a, T>(
    name: &'static str, lines: impl Parser<ParserInput<'a>, Output = T, Error = NomError<'a>>,
) -> impl Parser<ParserInput<'a>, Output = T, Error = NomError<'a>> {
    delimited(
        (opt(digit1), space, tag("begin"), tag(name), space),
        lines,
        opt((tag("end"), tag(name), space)),
    )
}

fn codespace_range_section(input: ParserInput) -> NomResult<CMapSection> {
    let ranges = many1(terminated(code_range_pair, space));
    section("codespacerange", ranges).map(CMapSection::CsRange).parse(input)
}

fn code_range_pair(input: ParserInput) -> NomResult<(SourceCode, SourceCode, CodeLen)> {
    map_opt(
        separated_pair(source_code, space, source_code),
        |((begin, begin_len), (end, end_len))| (begin_len == end_len).then_some((begin, end, begin_len)),
    )
    .parse(input)
}

/// The bytes of a hexadecimal string, which can contain white space.
fn hex_string<'a>(min: usize, max: usize) -> impl Parser<ParserInput<'a>, Output = Vec<u8>, Error = NomError<'a>> {
    delimited(
        pair(tag("<"), space),
        many_m_n(min, max, terminated(hex_char, space)),
        tag(">"),
    )
}

fn source_code(input: ParserInput) -> NomResult<(SourceCode, CodeLen)> {
    let (rest_of_input, bytes) = hex_string(1, 4).parse(input)?;
    let code_len = bytes.len();
    let source_code = bytes
        .into_iter()
        .rev()
        .zip(0..4)
        .map(|(byte, i)| 256u32.pow(i) * byte as u32)
        .sum();
    Ok((rest_of_input, (source_code, code_len as u8)))
}

fn bf_char_section(input: ParserInput) -> NomResult<CMapSection> {
    // Some real-world ToUnicode CMaps contain sections like `0 beginbfchar ... endbfchar`.
    // Accept empty sections to avoid failing extraction (specifically calling extract_text)
    let line = terminated(separated_pair(source_code, space, target_string), space);
    section("bfchar", many0(line)).map(CMapSection::BfChar).parse(input)
}

fn target_string(input: ParserInput) -> NomResult<Vec<u16>> {
    // according to specification dstString can be up to 512 bytes
    // in ToUnicode cmap these should be 2-byte big endian Unicode values
    // An empty string gives the code no text, and `<20>` is short for `<0020>`.
    map_opt(hex_string(0, 512), |bytes| match bytes.as_chunks() {
        ([], [low]) => Some(vec![u16::from(*low)]),
        (units, []) => Some(units.iter().map(|unit| u16::from_be_bytes(*unit)).collect()),
        _ => None,
    })
    .parse(input)
}

fn bf_range_section(input: ParserInput) -> NomResult<CMapSection> {
    // Some real-world ToUnicode CMaps contain sections like `0 beginbfrange ... endbfrange`.
    // Accept empty sections to avoid failing extraction (specifically calling extract_text)
    section("bfrange", many0(bf_range_line))
        .map(CMapSection::BfRange)
        .parse(input)
}

fn bf_range_line(input: ParserInput) -> NomResult<SourceRangeMapping> {
    let target = alt((target_string.map(|res| vec![res]), range_target_array));
    terminated(separated_pair(code_range_pair, space, target), space).parse(input)
}

fn range_target_array(input: ParserInput) -> NomResult<ArrayOfTargetStrings> {
    delimited(pair(tag("["), space), many1(terminated(target_string, space)), tag("]")).parse(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_span(s: &'_ [u8]) -> ParserInput<'_> {
        s
    }
    #[test]
    fn parse_1byte_source_code() {
        let data = b"<0A>";
        let (rem, res) = source_code(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, (0x0a, 1));
    }

    #[test]
    fn parse_source_code() {
        let data = b"<080F>";
        let (rem, res) = source_code(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, (0x080f, 2));
    }

    #[test]
    fn parse_invalid_source_code() {
        let data = b"<080g01>";
        assert!(source_code(test_span(data)).is_err())
    }

    #[test]
    fn parse_too_long_source_code() {
        let data = b"<080g01030a>";
        assert!(source_code(test_span(data)).is_err())
    }

    #[test]
    fn parse_code_range_pair() {
        let data = b"<080F> <08FF> ";
        let (rem, res) = code_range_pair(test_span(data)).unwrap();
        assert_eq!(rem, b" ");
        assert_eq!(res, (0x080f, 0x08ff, 2));
    }

    #[test]
    fn parse_code_range_pair_without_spaces() {
        let data = b"<080F><08FF>";

        let (rem, res) = code_range_pair(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, (0x080f, 0x08ff, 2));
    }

    #[test]
    fn parse_code_range_pair_with_not_matching_len() {
        let data = b"<080F> <08>";
        assert!(code_range_pair(test_span(data)).is_err())
    }

    #[test]
    fn parse_bfrange_line() {
        let data = b"<080f> <08ff> <09000110>\n";
        let (rem, res) = bf_range_line(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, ((0x080f, 0x08ff, 2), vec![vec![0x0900, 0x0110]]));
    }
    #[test]
    fn parse_bfrange_line_without_spaces() {
        let data = b"<080f><08ff><09000110>\n";
        let (rem, res) = bf_range_line(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, ((0x080f, 0x08ff, 2), vec![vec![0x0900, 0x0110]]));
    }

    #[test]
    fn parse_bfrange_line_array() {
        let data = b"<080f> <08ff> [ <09000110> <08fe> ] \n";
        let (rem, res) = bf_range_line(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, ((0x080f, 0x08ff, 2), vec![vec![0x0900, 0x0110], vec![0x08fe]]));
    }

    #[test]
    fn parse_bfrange_line_array_compact_and_multiline() {
        let expected = ((0x0001, 0x0003, 2), vec![vec![0x0041], vec![0x0042], vec![0x0043]]);
        for data in [
            &b"<0001> <0003> [<0041><0042><0043>]\n"[..],
            b"<0001> <0003> [\n<0041>\n<0042>\n<0043>\n]\n",
            b"<0001> <0003> [<0041> <0042>\r\n<0043>]\n",
            b"<0001> <0003>\n[<0041> % letter A\n<0042><0043>]\n",
        ] {
            let (rem, res) = bf_range_line(test_span(data)).unwrap();
            assert_eq!(rem, b"", "{:?}", String::from_utf8_lossy(data));
            assert_eq!(res, expected, "{:?}", String::from_utf8_lossy(data));
        }

        // An empty target array stays invalid.
        assert!(bf_range_line(test_span(b"<0001> <0001> []\n")).is_err());
    }
    #[test]
    fn parse_invalid_bfrange_line() {
        let data = b"<080f> <08ff> [ <09000110> <08FF> <09fe80> ]\n";
        assert!(bf_range_line(test_span(data)).is_err())
    }

    #[test]
    fn parse_codespace_range_section() {
        let data = b"1 begincodespacerange\n\
            <0000> <FFFF> \n\
        endcodespacerange\n";
        let (rem, res) = codespace_range_section(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(res, CMapSection::CsRange(vec![(0x0000, 0xffff, 2)]));
    }

    #[test]
    fn parse_bf_range_section() {
        let data = b"3 beginbfrange \n\
            <0000> <000f> <0000>\n\
            <0010> <001f> <00000010> \n\
            <0020>  <002f> [<0000> <00000010> ]\n\
        endbfrange\n";

        let (rem, res) = bf_range_section(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(
            res,
            CMapSection::BfRange(vec![
                ((0x0000, 0x000f, 2), vec![vec![0x0000]]),
                ((0x0010, 0x001f, 2), vec![vec![0x0000, 0x0010]]),
                ((0x0020, 0x002f, 2), vec![vec![0x0000], vec![0x0000, 0x0010]]),
            ])
        );
    }

    #[test]
    fn parse_bf_char_section() {
        let data = b"4 beginbfchar \n\
            <1d> <0066 0069>\n\
            <1e> <00A0>\n\
            <1f> <0066 0066>
            <20> <0020>\n\
        endbfchar\n";
        let (rem, res) = bf_char_section(test_span(data)).unwrap();
        assert_eq!(rem, b"");
        assert_eq!(
            res,
            CMapSection::BfChar(vec![
                ((0x1d, 1), vec![0x0066, 0x0069]),
                ((0x1e, 1), vec![0x00a0]),
                ((0x1f, 1), vec![0x0066, 0x0066]),
                ((0x20, 1), vec![0x0020]),
            ])
        );
    }

    /// Real producers write these around the same mappings.
    #[test]
    fn parse_cmap_whatever_precedes_the_sections() {
        for preamble in [
            // The usual form.
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo <<\n\
             /Registry (Adobe)\n/Ordering (UCS)\n/Supplement 0\n>> def\n/CMapName /Adobe-Identity-UCS def\n\
             /CMapType 2 def\n",
            "/CIDSystemInfo 3 dict dup begin\n  /Registry (callas) def\n  /Ordering (MyriadPro-Regular14-UCMap) def\n  \
             /Supplement 0 def\nend def\n",
            "/CIDSystemInfo << /Registry(Adobe) /Ordering(UCS) /Supplement 0>>def\n",
            "/CMapName /Adobe-UCS-0 def\n/CMapVersion 10.001 def\n/CMapVersion 0 def\n/UIDOffset 950 def\n\
             /XUID [1 10 25343] def\n/WMode 0 def\n",
            // LuaMetaTeX.
            "%!PS-Adobe-3.0 Resource-CMap\n%%Title: (TeX-HAFTBR-LMSans10-Bold-0 TeX HAFTBR-LMSans10-Bold 0)|\n\
             /CIDInit /ProcSet findresource begin\n  12 dict begin\n    begincmap\n      /CIDSystemInfo\n        \
             << /Registry (TeX) /Ordering (HAFTBR-LMSans10-Bold) /Supplement 0 >>\n      def\n      /CMapName\n        \
             /TeX-Identity-HAFTBR-LMSans10-Bold\n      def\n      /CMapType\n        2\n      def\n      ",
            // InDesign and CorelDRAW: no `/` before a key.
            "begincmap\nCIDSystemInfo\n<< /Registry (Adobe)\n/Ordering (UCS) /Supplement 0 >> def\nWMode 0 def\n",
            // Distiller: `def` in a dictionary. Others: no dictionary, and no `def` after a value.
            "/CIDSystemInfo <<\r/Registry (Times-Roman+0) def\r/Ordering (T1UV) def\r/Supplement 0 def\r>> def\r",
            "/CIDSystemInfo\n  /Registry (Adobe) def\n  /Ordering (Identity) def\n  /Supplement 0 def\nend def\n",
            "/CMapName /Uni-Utf8-H\n/CMapType 2 def\n",
            // A `%` that starts no comment, and a `(` that starts no string.
            "/CIDSystemInfo << /Registry (100% Adobe) /Ordering (UCS) /Supplement 0 >> def ",
            "/CMapName /Helvetica(1 def\n",
            "/Adobe-Korea1-UCS2 usecmap\n/CMapName /beginbfchar def\n% 1 beginbfchar <0003> <0042>\n",
            "begincmap\n",
            "",
        ] {
            let sections = "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
                 1 beginbfchar\n<0003> <0041>\nendbfchar\nendcmap\n";
            assert_eq!(
                parse([preamble, sections].concat().as_bytes()).expect(preamble),
                [
                    CMapSection::CsRange(vec![(0x0000, 0xffff, 2)]),
                    CMapSection::BfChar(vec![((0x0003, 2), vec![0x0041])]),
                ],
                "{preamble}"
            );
        }
    }

    #[test]
    fn parse_sections_without_white_space() {
        let data = b"1 begincodespacerange<00><FF>endcodespacerange 2 beginbfrange<01><02><0041><03><04>[<0043>\
            <0044>]endbfrange 1 beginbfchar<05><0045>endbfchar endcmap";
        assert_eq!(
            parse(data).unwrap(),
            [
                CMapSection::CsRange(vec![(0x00, 0xff, 1)]),
                CMapSection::BfRange(vec![
                    ((0x01, 0x02, 1), vec![vec![0x0041]]),
                    ((0x03, 0x04, 1), vec![vec![0x0043], vec![0x0044]]),
                ]),
                CMapSection::BfChar(vec![((0x05, 1), vec![0x0045])]),
            ]
        );
    }

    #[test]
    fn parse_unusual_strings() {
        let data = b"4 beginbfchar\n<01> <>\n<02> <20>\n<0003\r> <0041\r>\n<04> < 00 42 0043 >\nendbfchar\n";
        assert_eq!(
            parse(data).unwrap(),
            [CMapSection::BfChar(vec![
                ((0x01, 1), vec![]),
                ((0x02, 1), vec![0x0020]),
                ((0x0003, 2), vec![0x0041]),
                ((0x04, 1), vec![0x0042, 0x0043]),
            ])]
        );
    }

    #[test]
    fn parse_other_sections_when_a_line_is_invalid() {
        let data = b"3 beginbfchar\n<01> <0041>\n<02> /B\n<03> <0043>\nendbfchar\n\
            2 beginbfrange\n<00> <FFFF> <0061>\n<05> <06> <0061>\nendbfrange\n\
            1 beginbfchar\n<07> <0063>\nendbfchar\n";
        assert_eq!(
            parse(data).unwrap(),
            [
                CMapSection::BfChar(vec![((0x01, 1), vec![0x0041])]),
                CMapSection::BfRange(vec![]),
                CMapSection::BfChar(vec![((0x07, 1), vec![0x0063])]),
            ]
        );
    }

    #[test]
    fn parse_cmap_with_cids() {
        let codespace = "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n";
        let cids = "1 begincidrange\n<0000> <FFFF> 0\nendcidrange\n";
        let chars = "1 beginbfchar\n<0041> <0041>\nendbfchar\n";

        assert!(parse([codespace, cids].concat().as_bytes()).is_err());
        assert!(parse(cids.as_bytes()).is_err());
        assert_eq!(parse([codespace, chars, cids].concat().as_bytes()).unwrap().len(), 2);
        assert_eq!(parse(codespace.as_bytes()).unwrap().len(), 1);
    }

    /// Each `%` starts a comment that runs to the end of the stream, which must be read once.
    #[test]
    fn parse_long_comment_without_end_of_line() {
        let data = [&b"1 beginbfchar <01> <0041> endbfchar "[..], &vec![b'%'; 1 << 20]].concat();
        assert_eq!(parse(&data).unwrap().len(), 1);
        assert!(parse(&vec![b'%'; 1 << 20]).is_err());
    }

    #[test]
    fn parse_cmap_whatever_follows_endcmap() {
        // LibreOffice wrote `define resource` (two words) in this postamble; other
        // producers end the stream right after `endcmap` or leave out the closing `end`s.
        let body = b"/CIDInit/ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo<<
/Registry (Adobe)
/Ordering (UCS)
/Supplement 0
>> def
/CMapName/Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<00> <FF>
endcodespacerange
1 beginbfchar
<01> <0041>
endbfchar
endcmap";
        for postamble in [
            &b"\nCMapName currentdict /CMap define resource pop\nend\nend\n"[..],
            b"\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
            b"\nCMapName currentdict /CMap defineresource pop\n",
            b"\n",
            b"",
        ] {
            let data = [&body[..], postamble].concat();
            let (_, sections) = cmap_stream(test_span(&data)).unwrap();
            assert!(
                sections.contains(&CMapSection::BfChar(vec![((0x01, 1), vec![0x0041])])),
                "{}",
                String::from_utf8_lossy(postamble)
            );
        }
    }

    #[test]
    fn parse_cmap_without_spaces_around_delimiters() {
        // Shape emitted by Polaris Office: no white-space before `def` after `>>`,
        // nor between `currentdict` and `/CMap`.
        let data = b"/CIDInit/ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry(Adobe) /Ordering(UCS) /Supplement 0>>def
/CMapName /Adobe-Identity-UCS def
1 begincodespacerange
<0000> <ffff>
endcodespacerange
1 beginbfchar
<0c6d> <2460>
endbfchar
endcmap
CMapName currentdict/CMap defineresource pop
end
end
";
        let (_, sections) = cmap_stream(test_span(data)).unwrap();
        assert!(sections.contains(&CMapSection::BfChar(vec![((0x0c6d, 2), vec![0x2460])])));
    }

    /// The names that xdvipdfmx writes for a font that it loads from a file.
    #[test]
    fn parse_cmap_with_a_file_path_as_name() {
        for name in [
            "//usr/local/texlive/2008/texmf-dist/fonts/opentype/public/lm/lmroman12-bold.otf,000-UTF16",
            "//Library/Fonts/Times New Roman.ttf,000-UTF16",
            "/C:/Windows/Fonts/arial.ttf,000-UTF16",
        ] {
            let data = format!(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapName {name} def\n\
                 /CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
                 1 beginbfchar\n<0003> <0041>\nendbfchar\nendcmap\n"
            );
            let (_, sections) = cmap_stream(test_span(data.as_bytes())).expect(name);
            assert!(sections.contains(&CMapSection::BfChar(vec![((0x0003, 2), vec![0x0041])])));
        }
    }

    #[test]
    fn parse_cmap_section_1() {
        let data = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo <<
/Registry (Adobe)
/Ordering (UCS)
/Supplement 0
>> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
96 beginbfrange
<0000> <00FF> <0000>
<0100> <01FF> <0100>
<0200> <02FF> <0200>
<0300> <03FF> <0300>
<0400> <04FF> <0400>
<0500> <05FF> <0500>
<0600> <06FF> <0600>
<0700> <07FF> <0700>
<0800> <08FF> <0800>
<0900> <09FF> <0900>
<0A00> <0AFF> <0A00>
<0B00> <0BFF> <0B00>
<0C00> <0CFF> <0C00>
<0D00> <0DFF> <0D00>
<0E00> <0EFF> <0E00>
<0F00> <0FFF> <0F00>
<1000> <10FF> <1000>
<1100> <11FF> <1100>
<1200> <12FF> <1200>
<1300> <13FF> <1300>
<1400> <14FF> <1400>
<1500> <15FF> <1500>
<1600> <16FF> <1600>
<1700> <17FF> <1700>
<1800> <18FF> <1800>
<1900> <19FF> <1900>
<1A00> <1AFF> <1A00>
<1B00> <1BFF> <1B00>
<1C00> <1CFF> <1C00>
<1D00> <1DFF> <1D00>
<1E00> <1EFF> <1E00>
<1F00> <1FFF> <1F00>
<2000> <20FF> <2000>
<2100> <21FF> <2100>
<2200> <22FF> <2200>
<2300> <23FF> <2300>
<2400> <24FF> <2400>
<2500> <25FF> <2500>
<2600> <26FF> <2600>
<2700> <27FF> <2700>
<2800> <28FF> <2800>
<2900> <29FF> <2900>
<2A00> <2AFF> <2A00>
<2B00> <2BFF> <2B00>
<2C00> <2CFF> <2C00>
<2D00> <2DFF> <2D00>
<2E00> <2EFF> <2E00>
<2F00> <2FFF> <2F00>
<3000> <30FF> <3000>
<3100> <31FF> <3100>
<3200> <32FF> <3200>
<3300> <33FF> <3300>
<3400> <34FF> <3400>
<3500> <35FF> <3500>
<3600> <36FF> <3600>
<3700> <37FF> <3700>
<3800> <38FF> <3800>
<3900> <39FF> <3900>
<3A00> <3AFF> <3A00>
<3B00> <3BFF> <3B00>
<3C00> <3CFF> <3C00>
<3D00> <3DFF> <3D00>
<3E00> <3EFF> <3E00>
<3F00> <3FFF> <3F00>
<4000> <40FF> <4000>
<4100> <41FF> <4100>
<4200> <42FF> <4200>
<4300> <43FF> <4300>
<4400> <44FF> <4400>
<4500> <45FF> <4500>
<4600> <46FF> <4600>
<4700> <47FF> <4700>
<4800> <48FF> <4800>
<4900> <49FF> <4900>
<4A00> <4AFF> <4A00>
<4B00> <4BFF> <4B00>
<4C00> <4CFF> <4C00>
<4D00> <4DFF> <4D00>
<4E00> <4EFF> <4E00>
<4F00> <4FFF> <4F00>
<5000> <50FF> <5000>
<5100> <51FF> <5100>
<5200> <52FF> <5200>
<5300> <53FF> <5300>
<5400> <54FF> <5400>
<5500> <55FF> <5500>
<5600> <56FF> <5600>
<5700> <57FF> <5700>
<5800> <58FF> <5800>
<5900> <59FF> <5900>
<5A00> <5AFF> <5A00>
<5B00> <5BFF> <5B00>
<5C00> <5CFF> <5C00>
<5D00> <5DFF> <5D00>
<5E00> <5EFF> <5E00>
<5F00> <5FFF> <5F00>
endbfrange
96 beginbfrange
<6000> <60FF> <6000>
<6100> <61FF> <6100>
<6200> <62FF> <6200>
<6300> <63FF> <6300>
<6400> <64FF> <6400>
<6500> <65FF> <6500>
<6600> <66FF> <6600>
<6700> <67FF> <6700>
<6800> <68FF> <6800>
<6900> <69FF> <6900>
<6A00> <6AFF> <6A00>
<6B00> <6BFF> <6B00>
<6C00> <6CFF> <6C00>
<6D00> <6DFF> <6D00>
<6E00> <6EFF> <6E00>
<6F00> <6FFF> <6F00>
<7000> <70FF> <7000>
<7100> <71FF> <7100>
<7200> <72FF> <7200>
<7300> <73FF> <7300>
<7400> <74FF> <7400>
<7500> <75FF> <7500>
<7600> <76FF> <7600>
<7700> <77FF> <7700>
<7800> <78FF> <7800>
<7900> <79FF> <7900>
<7A00> <7AFF> <7A00>
<7B00> <7BFF> <7B00>
<7C00> <7CFF> <7C00>
<7D00> <7DFF> <7D00>
<7E00> <7EFF> <7E00>
<7F00> <7FFF> <7F00>
<8000> <80FF> <8000>
<8100> <81FF> <8100>
<8200> <82FF> <8200>
<8300> <83FF> <8300>
<8400> <84FF> <8400>
<8500> <85FF> <8500>
<8600> <86FF> <8600>
<8700> <87FF> <8700>
<8800> <88FF> <8800>
<8900> <89FF> <8900>
<8A00> <8AFF> <8A00>
<8B00> <8BFF> <8B00>
<8C00> <8CFF> <8C00>
<8D00> <8DFF> <8D00>
<8E00> <8EFF> <8E00>
<8F00> <8FFF> <8F00>
<9000> <90FF> <9000>
<9100> <91FF> <9100>
<9200> <92FF> <9200>
<9300> <93FF> <9300>
<9400> <94FF> <9400>
<9500> <95FF> <9500>
<9600> <96FF> <9600>
<9700> <97FF> <9700>
<9800> <98FF> <9800>
<9900> <99FF> <9900>
<9A00> <9AFF> <9A00>
<9B00> <9BFF> <9B00>
<9C00> <9CFF> <9C00>
<9D00> <9DFF> <9D00>
<9E00> <9EFF> <9E00>
<9F00> <9FFF> <9F00>
<A000> <A0FF> <A000>
<A100> <A1FF> <A100>
<A200> <A2FF> <A200>
<A300> <A3FF> <A300>
<A400> <A4FF> <A400>
<A500> <A5FF> <A500>
<A600> <A6FF> <A600>
<A700> <A7FF> <A700>
<A800> <A8FF> <A800>
<A900> <A9FF> <A900>
<AA00> <AAFF> <AA00>
<AB00> <ABFF> <AB00>
<AC00> <ACFF> <AC00>
<AD00> <ADFF> <AD00>
<AE00> <AEFF> <AE00>
<AF00> <AFFF> <AF00>
<B000> <B0FF> <B000>
<B100> <B1FF> <B100>
<B200> <B2FF> <B200>
<B300> <B3FF> <B300>
<B400> <B4FF> <B400>
<B500> <B5FF> <B500>
<B600> <B6FF> <B600>
<B700> <B7FF> <B700>
<B800> <B8FF> <B800>
<B900> <B9FF> <B900>
<BA00> <BAFF> <BA00>
<BB00> <BBFF> <BB00>
<BC00> <BCFF> <BC00>
<BD00> <BDFF> <BD00>
<BE00> <BEFF> <BE00>
<BF00> <BFFF> <BF00>
endbfrange
64 beginbfrange
<C000> <C0FF> <C000>
<C100> <C1FF> <C100>
<C200> <C2FF> <C200>
<C300> <C3FF> <C300>
<C400> <C4FF> <C400>
<C500> <C5FF> <C500>
<C600> <C6FF> <C600>
<C700> <C7FF> <C700>
<C800> <C8FF> <C800>
<C900> <C9FF> <C900>
<CA00> <CAFF> <CA00>
<CB00> <CBFF> <CB00>
<CC00> <CCFF> <CC00>
<CD00> <CDFF> <CD00>
<CE00> <CEFF> <CE00>
<CF00> <CFFF> <CF00>
<D000> <D0FF> <D000>
<D100> <D1FF> <D100>
<D200> <D2FF> <D200>
<D300> <D3FF> <D300>
<D400> <D4FF> <D400>
<D500> <D5FF> <D500>
<D600> <D6FF> <D600>
<D700> <D7FF> <D700>
<D800> <D8FF> <D800>
<D900> <D9FF> <D900>
<DA00> <DAFF> <DA00>
<DB00> <DBFF> <DB00>
<DC00> <DCFF> <DC00>
<DD00> <DDFF> <DD00>
<DE00> <DEFF> <DE00>
<DF00> <DFFF> <DF00>
<E000> <E0FF> <E000>
<E100> <E1FF> <E100>
<E200> <E2FF> <E200>
<E300> <E3FF> <E300>
<E400> <E4FF> <E400>
<E500> <E5FF> <E500>
<E600> <E6FF> <E600>
<E700> <E7FF> <E700>
<E800> <E8FF> <E800>
<E900> <E9FF> <E900>
<EA00> <EAFF> <EA00>
<EB00> <EBFF> <EB00>
<EC00> <ECFF> <EC00>
<ED00> <EDFF> <ED00>
<EE00> <EEFF> <EE00>
<EF00> <EFFF> <EF00>
<F000> <F0FF> <F000>
<F100> <F1FF> <F100>
<F200> <F2FF> <F200>
<F300> <F3FF> <F300>
<F400> <F4FF> <F400>
<F500> <F5FF> <F500>
<F600> <F6FF> <F600>
<F700> <F7FF> <F700>
<F800> <F8FF> <F800>
<F900> <F9FF> <F900>
<FA00> <FAFF> <FA00>
<FB00> <FBFF> <FB00>\r
<FC00> <FCFF> <FC00>
<FD00> <FDFF> <FD00>
<FE00> <FEFF> <FE00>
<FF00> <FFFF> <FF00>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end";
        assert!(cmap_stream(test_span(data)).is_ok())
    }

    #[test]
    fn parse_cmap_section_2() {
        let data = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CMapType 2 def
/CMapName/R27 def
1 begincodespacerange
<0000><ffff>
endcodespacerange
78 beginbfrange
<0020><0020><0020>
<0028><0028><0028>
<0029><0029><0029>
<002b><002b><002b>
<002c><002c><002c>
<002d><002d><002d>
<002e><002e><002e>
<002f><002f><002f>
<0030><0030><0030>
<0031><0031><0031>
<0032><0032><0032>
<0033><0033><0033>
<0034><0034><0034>
<0035><0035><0035>
<0036><0036><0036>
<0037><0037><0037>
<0038><0038><0038>
<0039><0039><0039>
<003a><003a><003a>
<003d><003d><003d>
<0041><0041><0041>
<0042><0042><0042>
<0043><0043><0043>
<0044><0044><0044>
<0045><0045><0045>
<0046><0046><0046>
<0047><0047><0047>
<0048><0048><0048>
<0049><0049><0049>
<004a><004a><004a>
<004b><004b><004b>
<004c><004c><004c>
<004d><004d><004d>
<004e><004e><004e>
<004f><004f><004f>
<0050><0050><0050>
<0052><0052><0052>
<0053><0053><0053>
<0054><0054><0054>
<0055><0055><0055>
<0056><0056><0056>
<0057><0057><0057>
<0058><0058><0058>
<005a><005a><005a>
<005c><005c><005c>
<0061><0061><0061>
<0062><0062><0062>
<0063><0063><0063>
<0064><0064><0064>
<0065><0065><0065>
<0066><0066><0066>
<0067><0067><0067>
<0068><0068><0068>
<0069><0069><0069>
<006a><006a><006a>
<006b><006b><006b>
<006c><006c><006c>
<006d><006d><006d>
<006e><006e><006e>
<006f><006f><006f>
<0070><0070><0070>
<0072><0072><0072>
<0073><0073><0073>
<0074><0074><0074>
<0075><0075><0075>
<0076><0076><0076>
<0077><0077><0077>
<0078><0078><0078>
<0079><0079><0079>
<007a><007a><007a>
<007c><007c><007c>
<00a3><00a3><00a3>
<00d6><00d6><00d6>
<00df><00df><00df>
<00e4><00e4><00e4>
<00f6><00f6><00f6>
<00fc><00fc><00fc>
<2019><2019><2019>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end end
";
        assert!(cmap_stream(test_span(data)).is_ok())
    }

    #[test]
    fn parse_cmap_section_bfchar() {
        let data = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo
<< /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-UCS-0 def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
36 beginbfchar
<0000> <0000>
<0001> <004C>
<0002> <0069>
<0003> <0073>
<0004> <0074>
<0005> <0061>
<0006> <006F>
<0007> <0070>
<0008> <0065>
<0009> <0072>
<000A> <0063>
<000B> <006A>
<000C> <007A>
<000D> <006B>
<000E> <0064>
<000F> <0032>
<0010> <0030>
<0011> <0033>
<0012> <002D>
<0013> <0035>
<0014> <0031>
<0015> <0039>
<0016> <0034>
<0017> <0057>
<0018> <006C>
<0019> <0075>
<001A> <0142>
<001B> <0079>
<001C> <0077>
<001D> <004F>
<001E> <0044>
<001F> <0052>
<0020> <0068>
<0021> <006E>
<0022> <004B>
<0023> <0067>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end";
        assert!(cmap_stream(test_span(data)).is_ok())
    }

    #[test]
    fn parse_cmap_section_with_discontigous_range() {
        let data = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo
<< /Registry (Adobe)
/Ordering (UCS)
/Supplement 0
>> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
2 beginbfrange
<0000> <005E> <0020>
<005F> <0061> [<D83DDE00> <D83DDD27> <D83DDD28>]
endbfrange
1 beginbfchar
<3A51> <D840DC3E>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end";
        assert!(cmap_stream(test_span(data)).is_ok())
    }

    #[test]
    fn parse_truetype_cmap_section_with_1byte_bfchars() {
        let data = b"/CIDInit/ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo<<
/Registry (Adobe)
/Ordering (UCS)
/Supplement 0
>> def
/CMapName/Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<00> <FF>
endcodespacerange
29 beginbfchar
<01> <0054>
<02> <0068>
<03> <0065>
<04> <0020>
<05> <0044>
<06> <0061>
<07> <006E>
<08> <0067>
<09> <0072>
<0A> <006F>
<0B> <0066>
<0C> <0045>
<0D> <0062>
<0E> <006B>
<0F> <0073>
<10> <004A>
<11> <0069>
<12> <0075>
<13> <0063>
<14> <003A>
<15> <0070>
<16> <0074>
<17> <002F>
<18> <0076>
<19> <0042>
<1A> <0079>
<1B> <002E>
<1C> <006D>
<1D> <006C>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end\n";
        assert!(cmap_stream(test_span(data)).is_ok())
    }

    #[test]
    fn parse_cmap_section_with_lowercase_pracset_and_nospace_target_string() {
        let data = b"/CIDInit /Procset findresource begin
12 dict begin
begincmap
/CMapType 2 def
1 begincodespacerange
<0000><ffff>
endcodespacerange
4 beginbfchar
<1D50><AC1C>
<1E29><ACF5>
<43ED><D2B9>
<46FC><D5C8>
endbfchar
1 beginbfrange
<067B><0692><0020>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end\n";
        assert!(cmap_stream(test_span(data)).is_ok())
    }
    #[test]
    fn parse_cmap_section_error() {
        let data = b"%!PS-Adobe-3.0 Resource-CMap
%%DocumentNeededResources: ProcSet (CIDInit)
%%IncludeResource: ProcSet (CIDInit)
%%BeginResource: CMap (MyriadPro-Regular14-UCMap)
%%Title: (MyriadPro-Regular14-UCMap callas MyriadPro-Regular14-UCMap 0)
%%EndComments

/CIDInit /ProcSet findresource begin

12 dict begin

begincmap

/CIDSystemInfo 3 dict dup begin
  /Registry (callas) def
  /Ordering (MyriadPro-Regular14-UCMap) def
  /Supplement 0 def
end def

/CMapName /MyriadPro-Regular14-UCMap def
/CMapType 2 def

1 begincodespacerange
<1e> <a9>
endcodespacerange
7 beginbfchar
<1e> <00A0>
<1f> <0066 0066>
<20> <0020>
<56> <0056>
<5f> <005F>
<96> <2013>
<a9> <00A9>
endbfchar
8 beginbfrange
<28> <29> <0028>
<2c> <3a> <002C>
<41> <4b> <0041>
<4d> <54> <004D>
<61> <69> <0061>
<6c> <70> <006C>
<72> <77> <0072>
<79> <7a> <0079>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end

%%EndResource
%%EOF
";
        let res = cmap_stream(test_span(data));
        assert!(res.is_ok())
    }

    #[test]
    fn parse_cmap_byte_order_mark() {
        let data = b"\xEF\xBB\xBF/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe)/Ordering (UCS)/Supplement 0>> def
/CMapName /Adobe-Identity-UCS def /CMapType 2 def
1 begincodespacerange
<0003><0081>
endcodespacerange
23 beginbfrange
<0025><0025><0042>
<004F><004F><006C>
<0052><0052><006F>
<0046><0046><0063>
<004E><004E><006B>
<0048><0048><0065>
<0047><0047><0064>
<0003><0003><0020>
<0049><0049><0066>
<0055><0055><0072>
<0051><0051><006E>
<005A><005A><0077>
<0044><0044><0061>
<0053><0053><0070>
<004C><004C><0069>
<0057><0057><0074>
<0012><0012><002F>
<0029><0029><0046>
<0081><0081><00FC>
<0031><0031><004E>
<0058><0058><0075>
<004A><004A><0067>
<0056><0056><0073>
endbfrange
endcmap CMapName currentdict /CMap defineresource pop end end";
        assert!(cmap_stream(test_span(data)).is_ok())
    }
}
