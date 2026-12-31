//! Cross-reference stream compression when saving with options: FlateDecode with
//! PNG Up prediction (`/Predictor 12 /Columns 7`) when `compression_level > 0`
//! and not `ascii`, skipped when compression does not save space, and left
//! uncompressed at level 0, in plain saves, or in ASCII output.

use lopdf::xref::{XrefEntry, XrefType};
use lopdf::{
    Document, EncryptionState, EncryptionVersion, LoadOptions, Object, Permissions, SaveOptions, Stream, dictionary,
};

/// A document with one page and `extra_objects` small dictionary objects,
/// enough for cross-reference stream compression to save space.
fn document_with_objects(extra_objects: usize, cross_reference_type: XrefType) -> Document {
    let mut doc = Document::with_version("1.5");
    doc.reference_table.cross_reference_type = cross_reference_type;
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::string_literal(b"0123456789abcdef"),
            Object::string_literal(b"fedcba9876543210"),
        ]),
    );

    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"BT\n/F1 12 Tf\n100 700 Td\n(Hello xref) Tj\nET\n".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );

    let mut items = Vec::with_capacity(extra_objects);
    for i in 0..extra_objects {
        let id = doc.add_object(dictionary! {
            "Type" => "Item",
            "Number" => i as i64,
            "Label" => Object::string_literal(format!("item-{i}")),
        });
        items.push(Object::Reference(id));
    }

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "Items" => items,
    });
    doc.trailer.set("Root", catalog_id);
    doc
}

/// A minimal document whose cross-reference stream has so few entries that
/// compressing it with `/Filter` and `/DecodeParms` would grow the file.
fn tiny_document() -> Document {
    let mut doc = Document::with_version("1.5");
    doc.reference_table.cross_reference_type = XrefType::CrossReferenceStream;
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc
}

/// Find the byte offset after `startxref` and return the dictionary text of the
/// cross-reference stream located there.
fn xref_stream_dict_text(bytes: &[u8]) -> String {
    let marker = b"startxref";
    let startxref_pos = bytes
        .windows(marker.len())
        .rposition(|window| window == marker)
        .expect("saved PDF must contain startxref");
    let after = std::str::from_utf8(&bytes[startxref_pos + marker.len()..]).expect("ASCII startxref section");
    let offset: usize = after
        .split_whitespace()
        .next()
        .expect("offset after startxref")
        .parse()
        .expect("numeric startxref offset");

    let tail = &bytes[offset..];
    let dict_start = tail
        .windows(2)
        .position(|window| window == b"<<")
        .expect("xref stream dictionary start");
    let mut depth = 0usize;
    let mut pos = dict_start;
    while pos + 1 < tail.len() {
        match &tail[pos..pos + 2] {
            b"<<" => {
                depth += 1;
                pos += 2;
            }
            b">>" => {
                depth -= 1;
                pos += 2;
                if depth == 0 {
                    assert!(
                        tail[pos..].starts_with(b"stream\n") || tail[pos..].starts_with(b"\nstream\n"),
                        "expected stream keyword immediately after xref dictionary"
                    );
                    return String::from_utf8(tail[dict_start..pos].to_vec()).expect("ASCII xref dictionary");
                }
            }
            _ => pos += 1,
        }
    }
    panic!("unterminated xref stream dictionary");
}

fn assert_flate_predictor_12(dict: &str) {
    assert!(dict.contains("/Type/XRef"), "expected /Type/XRef in {dict}");
    assert!(
        dict.contains("/Filter/FlateDecode"),
        "expected /Filter/FlateDecode in {dict}"
    );
    assert!(
        dict.contains("/DecodeParms<</Predictor 12/Columns 7>>"),
        "expected Predictor 12 / Columns 7 in {dict}"
    );
}

fn assert_unfiltered(dict: &str) {
    assert!(dict.contains("/Type/XRef"), "expected /Type/XRef in {dict}");
    assert!(!dict.contains("/Filter"), "unexpected /Filter in {dict}");
    assert!(!dict.contains("/DecodeParms"), "unexpected /DecodeParms in {dict}");
}

fn assert_objects_equal(expected: &Document, loaded: &Document) {
    assert_eq!(loaded.xref_recovery, None, "xref stream should load without recovery");
    for (id, object) in &expected.objects {
        assert_eq!(loaded.get_object(*id).unwrap(), object, "mismatch at object {id:?}");
    }
}

fn save_with(doc: &mut Document, options: SaveOptions) -> Vec<u8> {
    let mut buffer = Vec::new();
    doc.save_with_options(&mut buffer, options).unwrap();
    buffer
}

fn xref_entry_key(entry: &XrefEntry) -> (u8, u32, u16) {
    match *entry {
        XrefEntry::Free => (0, 0, 0),
        XrefEntry::UnusableFree => (0, 0, 65535),
        XrefEntry::Normal { offset, generation } => (1, offset, generation),
        XrefEntry::Compressed { container, index } => (2, container, index),
    }
}

#[test]
fn save_modern_compresses_xref_stream() {
    let mut doc = document_with_objects(250, XrefType::CrossReferenceStream);

    let mut modern = Vec::new();
    doc.save_modern(&mut modern).unwrap();

    let dict = xref_stream_dict_text(&modern);
    assert_flate_predictor_12(&dict);

    let loaded = Document::load_mem(&modern).unwrap();
    assert_objects_equal(&doc, &loaded);

    let level_0 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_object_streams(true)
            .use_xref_streams(true)
            .compression_level(0)
            .build(),
    );
    assert!(
        modern.len() < level_0.len(),
        "expected save_modern ({}) to be smaller than level 0 ({})",
        modern.len(),
        level_0.len()
    );
}

#[test]
fn xref_stream_without_object_streams_compresses_at_level_6() {
    let mut doc = document_with_objects(250, XrefType::CrossReferenceStream);

    let level_6 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .use_object_streams(false)
            .compression_level(6)
            .build(),
    );

    let dict = xref_stream_dict_text(&level_6);
    assert_flate_predictor_12(&dict);

    let loaded = Document::load_mem(&level_6).unwrap();
    assert_objects_equal(&doc, &loaded);

    let level_0 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .use_object_streams(false)
            .compression_level(0)
            .build(),
    );
    assert!(
        level_6.len() < level_0.len(),
        "expected level 6 ({}) to be smaller than level 0 ({})",
        level_6.len(),
        level_0.len()
    );
}

#[test]
fn compressed_xref_stream_decodes_to_same_reference_table() {
    let mut doc = document_with_objects(250, XrefType::CrossReferenceStream);
    let xref_stream_obj_id = doc.max_id + 1;

    let level_6 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .use_object_streams(false)
            .compression_level(6)
            .build(),
    );
    let level_0 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .use_object_streams(false)
            .compression_level(0)
            .build(),
    );

    let loaded_6 = Document::load_mem(&level_6).unwrap();
    let loaded_0 = Document::load_mem(&level_0).unwrap();
    assert_eq!(loaded_6.xref_recovery, None);
    assert_eq!(loaded_0.xref_recovery, None);

    let entries_without_xref_stream = |loaded: &Document| -> Vec<(u32, (u8, u32, u16))> {
        loaded
            .reference_table
            .entries
            .iter()
            .filter(|&(&id, _)| id != xref_stream_obj_id)
            .map(|(&id, entry)| (id, xref_entry_key(entry)))
            .collect()
    };
    assert_eq!(
        entries_without_xref_stream(&loaded_6),
        entries_without_xref_stream(&loaded_0)
    );
    assert!(matches!(
        loaded_6.reference_table.get(xref_stream_obj_id),
        Some(XrefEntry::Normal { generation: 0, .. })
    ));
    assert!(matches!(
        loaded_0.reference_table.get(xref_stream_obj_id),
        Some(XrefEntry::Normal { generation: 0, .. })
    ));
}

#[test]
fn level_0_ascii_and_save_to_leave_xref_stream_uncompressed() {
    let mut doc = document_with_objects(250, XrefType::CrossReferenceStream);
    // Simulate a document whose trailer still carries `/DecodeParms` from a
    // previously loaded compressed cross-reference stream.
    doc.trailer.set(
        "DecodeParms",
        dictionary! {
            "Predictor" => 12,
            "Columns" => 7,
        },
    );

    // Default `SaveOptions::builder()` has compression level 0.
    let level_0 = save_with(&mut doc, SaveOptions::builder().use_xref_streams(true).build());
    assert_unfiltered(&xref_stream_dict_text(&level_0));
    let loaded_0 = Document::load_mem(&level_0).unwrap();
    assert_objects_equal(&doc, &loaded_0);

    // `ascii: true` uses only ASCIIHexDecode even when compression_level > 0, and emits 7-bit ASCII.
    let ascii = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .compression_level(6)
            .ascii(true)
            .build(),
    );
    let ascii_dict = xref_stream_dict_text(&ascii);
    assert!(ascii_dict.contains("/Type/XRef"), "expected /Type/XRef in {ascii_dict}");
    assert!(
        ascii_dict.contains("/Filter/ASCIIHexDecode"),
        "expected /Filter/ASCIIHexDecode in {ascii_dict}"
    );
    assert!(
        !ascii_dict.contains("FlateDecode"),
        "unexpected FlateDecode in {ascii_dict}"
    );
    assert!(
        !ascii_dict.contains("/DecodeParms"),
        "unexpected /DecodeParms in {ascii_dict}"
    );
    assert!(
        ascii.iter().all(|&b| matches!(b, b'\t' | b'\n' | b'\r' | b' '..=b'~')),
        "ASCII output must contain only 7-bit ASCII text bytes"
    );
    let loaded_ascii = Document::load_mem(&ascii).unwrap();
    assert_objects_equal(&doc, &loaded_ascii);

    // Plain `save_to` of a document with `XrefType::CrossReferenceStream` uses no filter.
    let mut plain = Vec::new();
    doc.save_to(&mut plain).unwrap();
    assert_unfiltered(&xref_stream_dict_text(&plain));
    let loaded_plain = Document::load_mem(&plain).unwrap();
    assert_objects_equal(&doc, &loaded_plain);
}

#[test]
fn tiny_document_skips_xref_compression_when_it_would_grow() {
    let mut doc = tiny_document();

    let level_6 = save_with(
        &mut doc,
        SaveOptions::builder()
            .use_xref_streams(true)
            .use_object_streams(false)
            .compression_level(6)
            .build(),
    );
    assert_unfiltered(&xref_stream_dict_text(&level_6));
    assert_objects_equal(&doc, &Document::load_mem(&level_6).unwrap());

    let mut modern = Vec::new();
    doc.save_modern(&mut modern).unwrap();
    assert_unfiltered(&xref_stream_dict_text(&modern));
    assert_objects_equal(&doc, &Document::load_mem(&modern).unwrap());
}

#[test]
fn compression_never_makes_the_file_larger() {
    for pretty in [false, true] {
        let mut compressed = 0;
        for extra_objects in 0..60 {
            let mut doc = document_with_objects(extra_objects, XrefType::CrossReferenceStream);
            let mut save = |level| {
                let options = SaveOptions::builder()
                    .use_xref_streams(true)
                    .compression_level(level)
                    .pretty(pretty)
                    .build();
                save_with(&mut doc, options)
            };
            let level_6 = save(6);
            let level_0 = save(0);

            if xref_stream_dict_text(&level_6).contains("FlateDecode") {
                compressed += 1;
                assert!(
                    level_6.len() < level_0.len(),
                    "{extra_objects} objects, pretty: {pretty}"
                );
            } else {
                assert_eq!(level_6, level_0, "{extra_objects} objects, pretty: {pretty}");
            }
        }
        assert!((1..60).contains(&compressed), "pretty: {pretty}");
    }
}

#[test]
fn object_id_gaps_with_multiple_index_sections_round_trip() {
    let mut doc = document_with_objects(50, XrefType::CrossReferenceStream);
    // Insert two more runs separated by gaps so `/Index` has several sections.
    for id in (200..300).chain(500..600) {
        doc.objects.insert(
            (id, 0),
            Object::Dictionary(dictionary! {
                "Type" => "SparseItem",
                "Id" => id as i64,
            }),
        );
    }
    doc.max_id = 599;

    for (name, bytes) in [
        (
            "xref stream only",
            save_with(
                &mut doc,
                SaveOptions::builder()
                    .use_xref_streams(true)
                    .use_object_streams(false)
                    .compression_level(6)
                    .build(),
            ),
        ),
        ("save_modern", {
            let mut buffer = Vec::new();
            doc.save_modern(&mut buffer).unwrap();
            buffer
        }),
    ] {
        let dict = xref_stream_dict_text(&bytes);
        assert_flate_predictor_12(&dict);
        let index_start = dict.find("/Index[").expect("xref stream must have /Index");
        let index_end = dict[index_start..].find(']').expect("closing bracket for /Index") + index_start;
        let index_nums: Vec<&str> = dict[index_start + "/Index[".len()..index_end]
            .split_whitespace()
            .collect();
        assert!(
            index_nums.len() >= 6,
            "{name}: expected multiple /Index sections, got {index_nums:?}"
        );

        let loaded = Document::load_mem(&bytes).unwrap();
        assert_objects_equal(&doc, &loaded);
        assert!(
            loaded.get_object((150, 0)).is_err(),
            "{name}: gap id 150 should be absent"
        );
        assert!(
            loaded.get_object((400, 0)).is_err(),
            "{name}: gap id 400 should be absent"
        );
    }
}

#[test]
fn encrypted_document_compresses_xref_stream_and_loads_with_password() {
    let mut doc = document_with_objects(250, XrefType::CrossReferenceStream);
    let expected_objects = doc.objects.clone();

    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner_secret",
        user_password: "user_secret",
        key_length: 128,
        permissions: Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();

    for (name, bytes) in [
        (
            "use_xref_streams without object streams",
            save_with(
                &mut doc,
                SaveOptions::builder()
                    .use_xref_streams(true)
                    .use_object_streams(false)
                    .compression_level(6)
                    .build(),
            ),
        ),
        (
            "use_xref_streams with object streams fallback",
            save_with(
                &mut doc,
                SaveOptions::builder()
                    .use_xref_streams(true)
                    .use_object_streams(true)
                    .compression_level(6)
                    .build(),
            ),
        ),
    ] {
        let dict = xref_stream_dict_text(&bytes);
        assert_flate_predictor_12(&dict);

        let loaded = Document::load_mem_with_options(&bytes, LoadOptions::with_password("user_secret")).unwrap();
        assert!(!loaded.is_encrypted(), "{name}: should be decrypted");
        assert_eq!(loaded.xref_recovery, None, "{name}: should not require recovery");
        for (id, expected) in &expected_objects {
            assert_eq!(
                loaded.get_object(*id).unwrap(),
                expected,
                "{name}: mismatch at object {id:?}"
            );
        }
    }
}
