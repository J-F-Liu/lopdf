use crate::Object;
use crate::parser::{NomResult, ParserInput, integer, is_regular, space};
use nom::Parser;
use nom::branch::alt;
use nom::bytes::complete::{tag, take, take_until, take_while1};
use nom::combinator::{map, recognize, rest, verify};
use nom::multi::{many_till, many0};
use nom::sequence::{delimited, pair, preceded, terminated};

/// The encoding that a Type 1 font program holds, as the elements of a `/Differences` array from
/// StandardEncoding. There are none if the program uses StandardEncoding. `None` if `program`, which
/// can be only the start of one, does not hold the whole encoding.
///
/// Another encoding fills an array with one `dup 12 /fi put` for each code, up to the next `def`.
pub(crate) fn encoding_differences(program: ParserInput) -> Option<Vec<Object>> {
    let start = (take_until("/Encoding"), tag("/Encoding"), space);
    let entries = many0(map(many_till(token, entry), |(_, entry)| entry));
    // One more byte shows that this is not the start of a longer word.
    let end = (many0(token), tag("def"), take(1usize));
    let (_, entries) = delimited(start, entries, end).parse(program).ok()?;
    Some(entries.into_iter().flatten().collect())
}

fn entry(input: ParserInput) -> NomResult<[Object; 2]> {
    let code = verify(integer, |code| (0..=255).contains(code));
    let name = preceded(tag("/"), take_while1(is_regular));
    let entry = (tag("dup"), space, code, space, name, space, tag("put"), space);
    map(entry, |(_, _, code, _, name, ..)| {
        [Object::Integer(code), Object::Name(name.to_vec())]
    })
    .parse(input)
}

/// An operator, a name or a single delimiter, but not the `def` that ends the encoding.
fn token(input: ParserInput) -> NomResult<ParserInput> {
    // `space` leaves a comment only if no end-of-line marker follows, so it is the last token.
    let last_comment = recognize(pair(tag("%"), rest));
    let token = alt((take_while1(is_regular), last_comment, take(1usize)));
    terminated(verify(token, |token: ParserInput| token != b"def"), space).parse(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn differences(program: &str) -> Option<String> {
        encoding_differences(program.as_bytes()).map(|entries| format!("{:?}", Object::Array(entries)))
    }

    #[test]
    fn reads_the_entries_up_to_def() {
        let program = "%!PS-AdobeFont-1.0: CMR10 003.002\n/FontName /CMR10 def\n/Encoding 256 array\n\
            0 1 255 {1 index exch /.notdef put} for\ndup 12 /fi put\ndup 44/comma put\nreadonly def\n\
            /FontBBox{-40 -250 1009 750 }readonly def\ndup 65 /B put\n";
        assert_eq!(differences(program).unwrap(), "[12 /fi 44 /comma]");
    }

    #[test]
    fn skips_invalid_entries() {
        let program = "/Encoding 256 array dup 300 /A put dup 127 / put dup /B put dup 67 /C put def ";
        assert_eq!(differences(program).unwrap(), "[67 /C]");
    }

    #[test]
    fn standard_encoding_has_no_entries() {
        assert_eq!(
            differences("/Encoding StandardEncoding def dup 65 /B put").unwrap(),
            "[]"
        );
    }

    #[test]
    fn needs_the_whole_encoding() {
        let program = "/Encoding 256 array\ndup 12 /fi put\ndup 44 /default put\nreadonly def\n";
        for end in 0..program.len() {
            assert_eq!(differences(&program[..end]), None);
        }
        assert_eq!(differences(program).unwrap(), "[12 /fi 44 /default]");
    }

    /// Each `%` starts a comment that runs to the end of the program, which must be read once.
    #[test]
    fn reads_a_long_comment_without_end_of_line_once() {
        let program = "/Encoding 256 array dup 12 /fi put ".to_owned() + &"%".repeat(1 << 20);
        assert_eq!(differences(&program), None);
    }
}
