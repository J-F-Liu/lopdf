use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};

fn build_single_page_doc(font_dict: lopdf::Dictionary, text_bytes: Vec<u8>) -> (Document, lopdf::ObjectId) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(font_dict);
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal(text_bytes)]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => resources_id,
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
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    (doc, font_id)
}

#[test]
fn indirect_differences_and_base_encoding() {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let type_id = doc.add_object(Object::Name(b"Encoding".to_vec()));
    let base_enc_id = doc.add_object(Object::Name(b"WinAnsiEncoding".to_vec()));
    let diff_id = doc.add_object(Object::Array(vec![
        Object::Integer(1),
        Object::Name(b"A".to_vec()),
        Object::Name(b"B".to_vec()),
    ]));
    let enc_id = doc.add_object(dictionary! {
        "Type" => type_id,
        "BaseEncoding" => base_enc_id,
        "Differences" => diff_id,
    });
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => enc_id,
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    // 0x01='A', 0x02='B' (from indirect /Differences), 0x80='€' (from indirect WinAnsiEncoding)
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal(vec![0x01, 0x02, 0x80])]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => resources_id,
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
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "AB€");
}

#[test]
fn indirect_code_and_glyph_in_differences() {
    let (mut doc, font_id) = build_single_page_doc(
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        },
        vec![0x01, 0x02, 0x80],
    );
    let code_id = doc.add_object(Object::Integer(1));
    let glyph_id = doc.add_object(Object::Name(b"A".to_vec()));
    let encoding = dictionary! {
        "BaseEncoding" => "WinAnsiEncoding",
        "Differences" => vec![code_id.into(), glyph_id.into(), "B".into()],
    };
    doc.get_dictionary_mut(font_id).unwrap().set("Encoding", encoding);

    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "AB€");
}

#[test]
fn indirect_non_encoding_type_is_rejected() {
    let mut doc = Document::with_version("1.5");
    let bad_type_id = doc.add_object(Object::Name(b"Font".to_vec()));
    let diff_id = doc.add_object(Object::Array(vec![Object::Integer(1), Object::Name(b"A".to_vec())]));
    let enc_id = doc.add_object(dictionary! {
        "Type" => bad_type_id,
        "BaseEncoding" => "WinAnsiEncoding",
        "Differences" => diff_id,
    });
    let font_dict = dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => enc_id,
    };

    // Indirect /Type /Font is not /Encoding, so get_font_encoding falls back to StandardEncoding.
    let encoding = font_dict.get_font_encoding(&doc).unwrap();
    let decoded = encoding.bytes_to_string(&[0x01, 0x80]).unwrap();
    assert_eq!(decoded, "");
}

#[test]
fn indirect_differences_cycle_falls_back_cleanly() {
    let (mut doc, font_id) = build_single_page_doc(
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        },
        vec![0x41],
    );
    let cycle_id = doc.new_object_id();
    doc.objects.insert(cycle_id, Object::Reference(cycle_id));
    let enc_id = doc.add_object(dictionary! {
        "Type" => "Encoding",
        "BaseEncoding" => "WinAnsiEncoding",
        "Differences" => cycle_id,
    });
    doc.get_dictionary_mut(font_id).unwrap().set("Encoding", enc_id);

    // Must not panic or infinite-loop; falls back to StandardEncoding where 0x41 == 'A'.
    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "A");
}

#[test]
fn indirect_type_cycle_falls_back_cleanly() {
    let mut doc = Document::with_version("1.5");
    let cycle_id = doc.new_object_id();
    doc.objects.insert(cycle_id, Object::Reference(cycle_id));
    let enc_id = doc.add_object(dictionary! {
        "Type" => cycle_id,
        "BaseEncoding" => "WinAnsiEncoding",
    });
    let font_dict = dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => enc_id,
    };

    // Cyclic /Type must not be treated as missing; get_font_encoding falls back to StandardEncoding.
    let encoding = font_dict.get_font_encoding(&doc).unwrap();
    let decoded = encoding.bytes_to_string(&[0x80]).unwrap();
    assert_eq!(decoded, "");
}

#[test]
fn indirect_identity_encoding_on_type0_font() {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let subtype_id = doc.add_object(Object::Name(b"Type0".to_vec()));
    let enc_name_id = doc.add_object(Object::Name(b"Identity-H".to_vec()));
    // CMap declares a narrow codespace `<0000> <0020>` that excludes `0x0041`;
    // Type0 + Identity-H widens it to `<0000> <FFFF>` via `has_identity_encoding`.
    let cmap_bytes = b"/CIDInit /ProcSet findresource begin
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
<0000> <0020>
endcodespacerange
1 beginbfchar
<0041> <0048>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end
";
    let to_unicode_id = doc.add_object(Stream::new(dictionary! {}, cmap_bytes.to_vec()));
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => subtype_id,
        "BaseFont" => "TestCID",
        "Encoding" => enc_name_id,
        "ToUnicode" => to_unicode_id,
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal(vec![0x00, 0x41])]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => resources_id,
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
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "H");
}
