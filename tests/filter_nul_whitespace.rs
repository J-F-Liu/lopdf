use lopdf::{Stream, dictionary};

#[test]
fn ascii_filters_skip_nul_as_white_space() {
    for (filter, data, expected) in [
        ("ASCIIHexDecode", &b"48\x0065>"[..], &b"He"[..]),
        ("ASCII85Decode", &b"87cUR\x00D]i,\"Ebo7~\x00>"[..], &b"Hello World"[..]),
    ] {
        let stream = Stream::new(dictionary! { "Filter" => filter }, data.to_vec());
        assert_eq!(stream.decompressed_content().unwrap(), expected, "{filter}");
    }
}
