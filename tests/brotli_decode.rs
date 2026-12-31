use lopdf::{DecompressError, Dictionary, Document, Error, LoadOptions, Object, Stream, dictionary};

const PAYLOAD: &[u8] = b"BrotliDecode works across filter layers.";
const COMPRESSED_PAYLOAD: &[u8] = &[
    27, 39, 0, 224, 28, 169, 83, 159, 59, 116, 45, 84, 246, 38, 39, 65, 136, 232, 26, 196, 37, 141, 13, 108, 192, 129,
    75, 84, 35, 221, 153, 78, 105, 229, 184, 47, 49, 2, 83, 8, 107, 4, 164,
];
const COMPRESSED_ASCII_HEX: &[u8] = &[11, 5, 128, 52, 56, 54, 53, 54, 99, 54, 99, 54, 102, 62, 3];
const COMPRESSED_XREF: &[u8] = &[
    27, 34, 0, 0, 4, 54, 224, 26, 71, 93, 117, 151, 221, 6, 135, 28, 200, 5, 14, 196, 81, 11, 176, 12, 144, 100, 228,
    47, 106, 153, 208, 15, 0,
];

fn brotli_stream(content: &[u8]) -> Stream {
    let mut dict = Dictionary::new();
    dict.set("Filter", "BrotliDecode");
    Stream::new(dict, content.to_vec())
}

fn brotli_xref_pdf() -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.5\n");
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>\nendobj\n");
    let xref_offset = pdf.len();
    assert_eq!(xref_offset, 184, "compressed xref offsets must match the fixture body");
    pdf.extend_from_slice(
        b"4 0 obj\n<< /Type /XRef /Size 5 /Root 1 0 R /W [1 4 2] /Length 33 /Filter /BrotliDecode >>\nstream\n",
    );
    pdf.extend_from_slice(COMPRESSED_XREF);
    pdf.extend_from_slice(b"\nendstream\nendobj\nstartxref\n184\n%%EOF\n");
    pdf
}

#[test]
fn brotli_filter_decodes_and_honors_output_limit() {
    let stream = brotli_stream(COMPRESSED_PAYLOAD);

    assert_eq!(stream.decompressed_content().unwrap(), PAYLOAD);
    assert_eq!(stream.decompressed_content_with_limit(PAYLOAD.len()).unwrap(), PAYLOAD);
    assert!(matches!(
        stream.decompressed_content_with_limit(PAYLOAD.len() - 1),
        Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) if limit == PAYLOAD.len() - 1
    ));
}

#[cfg(all(feature = "brotlic", not(target_family = "wasm")))]
#[test]
fn native_brotli_matches_rust_across_multiple_reads() {
    use std::io::Write;

    let mut encoder = brotlic::CompressorWriter::new(Vec::new());
    encoder.write_all(&PAYLOAD.repeat(2048)).unwrap();
    let compressed = encoder.into_inner().unwrap();
    let mut expected = Vec::new();
    brotli_decompressor::BrotliDecompress(&mut compressed.as_slice(), &mut expected).unwrap();

    let stream = brotli_stream(&compressed);
    assert_eq!(
        stream.decompressed_content_with_limit(expected.len()).unwrap(),
        expected
    );
    assert!(matches!(
        stream.decompressed_content_with_limit(4096),
        Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit: 4096 }))
    ));
}

#[test]
fn brotli_filter_rejects_truncated_input() {
    let stream = brotli_stream(&COMPRESSED_PAYLOAD[..COMPRESSED_PAYLOAD.len() - 1]);
    assert!(matches!(stream.decompressed_content(), Err(Error::InvalidStream(_))));
    assert!(matches!(
        stream.decompressed_content_with_limit(PAYLOAD.len()),
        Err(Error::InvalidStream(_))
    ));
}

#[test]
fn brotli_filter_is_bounded_before_the_next_filter_layer() {
    let mut dict = Dictionary::new();
    dict.set(
        "Filter",
        vec![Object::from("BrotliDecode"), Object::from("ASCIIHexDecode")],
    );
    let stream = Stream::new(dict, COMPRESSED_ASCII_HEX.to_vec());

    assert_eq!(stream.decompressed_content_with_limit(11).unwrap(), b"Hello");
    assert!(matches!(
        stream.decompressed_content_with_limit(5),
        Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit: 5 }))
    ));
}

#[test]
fn brotli_xref_stream_decodes_during_load_with_the_same_limit() {
    let pdf = brotli_xref_pdf();
    let document = Document::load_mem_with_options(&pdf, LoadOptions::with_max_decompressed_size(35)).unwrap();
    assert_eq!(document.get_pages().len(), 1);

    assert!(matches!(
        Document::load_mem_with_options(&pdf, LoadOptions::with_max_decompressed_size(34)),
        Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit: 34 }))
    ));
}

#[test]
fn brotli_filter_applies_predictor_parameters() {
    let expected = [100, 3, 101, 2, 102, 1];
    for (predictor, encoded) in [
        (12, b"\x0b\x04\x80\x02\x64\x03\x02\x01\xff\x02\x01\xff\x03".as_slice()),
        (2, b"\x8b\x02\x80\x64\x9f\x65\x9d\x66\x9b\x03".as_slice()),
    ] {
        let stream = Stream::new(
            dictionary! {
                "Filter" => "BrotliDecode",
                "DecodeParms" => dictionary! {"Predictor" => predictor, "Columns" => 2},
            },
            encoded.to_vec(),
        );
        assert_eq!(stream.decompressed_content().unwrap(), expected);
    }

    let stream = Stream::new(
        dictionary! {
            "Filter" => vec![Object::from("ASCIIHexDecode"), Object::from("BrotliDecode")],
            "DecodeParms" => vec![
                Object::Null,
                Object::Dictionary(dictionary! {"Predictor" => 12, "Columns" => 2}),
            ],
        },
        b"0b04800264030201ff0201ff03>".to_vec(),
    );
    assert_eq!(stream.decompressed_content().unwrap(), expected);
}

#[test]
fn brotli_chain_with_dict_decode_parms_applies_predictor_to_inner_filter() {
    use std::io::Write;

    const EXPECTED: &[u8] = &[100, 3, 101, 2, 102, 1];
    // Brotli of (Flate of PNG-Up-predictor-encoded EXPECTED). With a dict-form DecodeParms on a
    // multi-filter chain, the predictor belongs to the inner Flate layer, not Brotli's output.
    const BROTLI_OF_FLATED_PREDICTOR: &[u8] = &[
        11, 7, 128, 120, 156, 99, 74, 97, 102, 98, 252, 15, 68, 0, 8, 100, 2, 110, 3,
    ];
    let outer_brotli = Stream::new(
        dictionary! {
            "Filter" => vec![Object::from("BrotliDecode"), Object::from("FlateDecode")],
            "DecodeParms" => dictionary! { "Predictor" => 12, "Columns" => 2 },
        },
        BROTLI_OF_FLATED_PREDICTOR.to_vec(),
    );
    assert_eq!(outer_brotli.decompressed_content().unwrap(), EXPECTED);

    // The reverse order puts Brotli inner: Flate outer wraps Brotli-compressed predictor-encoded
    // EXPECTED, so dict-form DecodeParms must reach Brotli rather than the Flate layer.
    const BROTLI_OF_PREDICTOR: &[u8] = &[11, 4, 128, 2, 100, 3, 2, 1, 255, 2, 1, 255, 3];
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(BROTLI_OF_PREDICTOR).unwrap();
    let flated_brotli = encoder.finish().unwrap();
    let inner_brotli = Stream::new(
        dictionary! {
            "Filter" => vec![Object::from("FlateDecode"), Object::from("BrotliDecode")],
            "DecodeParms" => dictionary! { "Predictor" => 12, "Columns" => 2 },
        },
        flated_brotli,
    );
    assert_eq!(inner_brotli.decompressed_content().unwrap(), EXPECTED);
}
