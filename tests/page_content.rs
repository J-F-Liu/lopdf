use lopdf::{
    Document, Object, Stream,
    content::{Content, Operation},
    dictionary,
};

#[test]
fn get_page_content_separates_streams_at_token_boundary() {
    let mut doc = Document::with_version("1.5");
    // Producer writes stream that ends without trailing whitespace
    let s1 = doc.add_object(Stream::new(dictionary! {}, b"1 0 0 1 50".to_vec()));
    let s2 = doc.add_object(Stream::new(dictionary! {}, b"100 cm".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Contents" => vec![s1.into(), s2.into()],
    });

    let bytes = doc.get_page_content(page_id);
    let content = Content::decode(&bytes).unwrap();

    assert_eq!(content.operations.len(), 1);
    let op = &content.operations[0];
    assert_eq!(op.operator, "cm");
    let operands: Vec<f32> = op.operands.iter().map(|o| o.as_float().unwrap()).collect();

    assert_eq!(operands, [1.0, 0.0, 0.0, 1.0, 50.0, 100.0]);
}

#[test]
fn get_page_content_terminates_trailing_comment() {
    let mut doc = Document::with_version("1.5");
    // Producer writes stream that ends with a comment without EOL
    let s1 = doc.add_object(Stream::new(dictionary! {}, b"% a comment".to_vec()));
    let s2 = doc.add_object(Stream::new(dictionary! {}, b"1 0 0 1 50 100 cm".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Contents" => vec![s1.into(), s2.into()],
    });

    let bytes = doc.get_page_content(page_id);
    let content = Content::decode(&bytes).unwrap();

    assert_eq!(content.operations.len(), 1);
    let op = &content.operations[0];
    assert_eq!(op.operator, "cm");
    let operands: Vec<f32> = op.operands.iter().map(|o| o.as_float().unwrap()).collect();

    assert_eq!(operands, [1.0, 0.0, 0.0, 1.0, 50.0, 100.0]);
}

#[test]
fn encode_writes_inline_images_back_in_line() {
    let data = b"q BI /W 2 /H 1 /CS /G /BPC 8 ID \x00\xff\nEI Q";
    let content = Content::decode(data).unwrap();

    let encoded = content.encode().unwrap();
    assert_eq!(encoded, b"q\nBI /W 2 /H 1 /CS /G /BPC 8 ID \x00\xff\nEI\nQ");

    let decoded = Content::decode(&encoded).unwrap();
    let ops: Vec<&str> = decoded.operations.iter().map(|o| o.operator.as_str()).collect();
    assert_eq!(ops, ["q", "BI", "Q"]);
    let image = decoded.operations[1].operands[0].as_stream().unwrap();
    assert_eq!(image.content, b"\x00\xff");
    assert_eq!(image.dict.get(b"CS").unwrap().as_name().unwrap(), b"G");
}

#[test]
fn encode_writes_constructed_inline_image() {
    let image = Stream::new(
        dictionary! { "W" => 1, "H" => 1, "CS" => "RGB", "BPC" => 8 },
        b"EI ".to_vec(),
    );
    let content = Content {
        operations: vec![Operation::new("BI", vec![image.into()])],
    };

    let encoded = content.encode().unwrap();
    assert_eq!(encoded, b"BI /W 1 /H 1 /CS /RGB /BPC 8 ID EI \nEI");

    let decoded = Content::decode(&encoded).unwrap();
    assert_eq!(decoded.operations.len(), 1);
    assert_eq!(decoded.operations[0].operands[0].as_stream().unwrap().content, b"EI ");
}

#[test]
fn add_page_contents_appends_to_referenced_array() {
    let mut doc = Document::with_version("1.5");
    let s1 = doc.add_object(Stream::new(dictionary! {}, b"1 0 0 1 50 100 cm".to_vec()));
    let s2 = doc.add_object(Stream::new(dictionary! {}, b"0 g".to_vec()));
    let contents_id = doc.add_object(vec![s1.into(), s2.into()]);
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Contents" => contents_id,
    });

    doc.add_page_contents(page_id, b"0 0 m".to_vec()).unwrap();

    let streams = doc.get_page_contents(page_id);
    assert_eq!(streams.len(), 3);
    assert_eq!(&streams[..2], [s1, s2]);
    let ops: Vec<String> = Content::decode(&doc.get_page_content(page_id))
        .unwrap()
        .operations
        .into_iter()
        .map(|o| o.operator)
        .collect();
    assert_eq!(ops, ["cm", "g", "m"]);
}

#[test]
fn change_page_content_replaces_referenced_array() {
    let mut doc = Document::with_version("1.5");
    let s1 = doc.add_object(Stream::new(dictionary! {}, b"1 0 0 1 50 100 cm".to_vec()));
    let s2 = doc.add_object(Stream::new(dictionary! {}, b"0 g".to_vec()));
    let contents_id = doc.add_object(vec![s1.into(), s2.into()]);
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Contents" => contents_id,
    });

    doc.change_page_content(page_id, b"0 0 m".to_vec()).unwrap();

    let ops: Vec<String> = Content::decode(&doc.get_page_content(page_id))
        .unwrap()
        .operations
        .into_iter()
        .map(|o| o.operator)
        .collect();
    assert_eq!(ops, ["m"]);
}

#[test]
fn encode_writes_back_inline_images_whose_length_is_not_resolved() {
    // The data length of these images can't be worked out from their dictionaries: a colour
    // space named in the page resources, and a CCITTFax filter. Re-encoding must keep them.
    for data in [
        &b"q BI /W 2 /H 1 /BPC 8 /CS /CS0 ID \x01\x02\nEI Q"[..],
        b"q BI /W 8 /H 1 /IM true /F /CCF /DP << /K -1 /Columns 8 >> ID \x26\xa0\nEI Q",
    ] {
        let content = Content::decode(data).unwrap();
        let encoded = content.encode().unwrap();
        let decoded = Content::decode(&encoded).unwrap();

        let ops: Vec<&str> = decoded.operations.iter().map(|o| o.operator.as_str()).collect();
        assert_eq!(
            ops,
            ["q", "BI", "Q"],
            "encoded: {:?}",
            String::from_utf8_lossy(&encoded)
        );
        let image = decoded.operations[1].operands[0].as_stream().unwrap();
        let original = content.operations[1].operands[0].as_stream().unwrap();
        assert_eq!(image.content, original.content);
        assert_eq!(&image.content[..], &data[data.len() - 7..data.len() - 5]);
    }
}

#[test]
fn encode_does_not_keep_a_stale_abbreviated_length_on_inline_images() {
    // Both the `/L`-resolved path and the `EI` fallback path must drop the source `/L`
    // rather than emitting it alongside data of a different length.
    for data in [
        &b"q BI /W 4 /H 1 /BPC 8 /CS /CS0 /L 1 ID abcd\nEI Q"[..],
        b"q BI /W 4 /H 1 /BPC 8 /CS /DeviceGray /L 4 ID abcd\nEI Q",
    ] {
        let content = Content::decode(data).unwrap();
        let image = content.operations[1].operands[0].as_stream().unwrap();
        assert_eq!(image.content, b"abcd");
        assert!(image.dict.get(b"L").is_err(), "stale /L kept: {:?}", image.dict);

        let encoded = content.encode().unwrap();
        let text = String::from_utf8_lossy(&encoded);
        assert!(!text.contains("/L "), "stale /L written: {text}");
        assert!(!text.contains("/Length "), "Length written into inline image: {text}");

        let decoded = Content::decode(&encoded).unwrap();
        let image = decoded.operations[1].operands[0].as_stream().unwrap();
        assert_eq!(image.content, b"abcd");
    }
}

/// The operators of the page's content.
fn page_operators(doc: &Document, page_id: (u32, u16)) -> Vec<String> {
    let content = doc.get_and_decode_page_content(page_id).unwrap();
    content.operations.into_iter().map(|op| op.operator).collect()
}

fn image() -> Stream {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => 1,
        "Height" => 1,
        "ColorSpace" => "DeviceGray",
        "BitsPerComponent" => 8,
    };
    Stream::new(dict, vec![0])
}

#[test]
fn insert_image_into_a_page_without_contents() {
    let empty_pages = [
        dictionary! { "Type" => "Page" },
        dictionary! { "Type" => "Page", "Contents" => Object::Null },
        dictionary! { "Type" => "Page", "Contents" => Vec::<Object>::new() },
    ];
    for page in empty_pages {
        let mut doc = Document::with_version("1.5");
        let page_id = doc.add_object(page);

        doc.insert_image(page_id, image(), (10.0, 20.0), (30.0, 40.0)).unwrap();
        assert_eq!(page_operators(&doc, page_id), ["q", "cm", "Do", "Q"]);
        assert_eq!(doc.get_page_images(page_id).unwrap().len(), 1);

        doc.insert_image(page_id, image(), (50.0, 20.0), (30.0, 40.0)).unwrap();
        assert_eq!(
            page_operators(&doc, page_id),
            ["q", "cm", "Do", "Q", "q", "cm", "Do", "Q"]
        );
        assert_eq!(doc.get_page_images(page_id).unwrap().len(), 2);
    }
}

#[test]
fn insert_form_object_into_a_page_without_contents() {
    let mut doc = Document::with_version("1.5");
    let page_id = doc.add_object(dictionary! { "Type" => "Page" });

    let form = lopdf::xobject::form(vec![0.0, 0.0, 10.0, 10.0], vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0], vec![]);
    doc.insert_form_object(page_id, form).unwrap();
    assert_eq!(page_operators(&doc, page_id), ["q", "Q", "Do"]);
}

#[test]
fn change_page_content_of_a_page_without_contents() {
    let mut doc = Document::with_version("1.5");
    let page_id = doc.add_object(dictionary! { "Type" => "Page" });

    doc.change_page_content(page_id, b"0 0 10 10 re f".to_vec()).unwrap();
    assert_eq!(page_operators(&doc, page_id), ["re", "f"]);

    // An ID that is not a page is still an error.
    assert!(doc.change_page_content((99, 0), vec![]).is_err());
}

#[test]
fn replace_text_keeps_other_pages_that_show_the_same_stream() {
    let text = |text: &str| Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ],
    };
    // One stream for all pages, as when a page is copied to fill in a form for each person.
    for in_array in [false, true] {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let content_id = doc.add_object(Stream::new(dictionary! {}, text("NAME").encode().unwrap()));
        let contents = if in_array {
            vec![content_id.into()].into()
        } else {
            content_id.into()
        };
        let page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "Contents" => Object::clone(&contents),
        };
        let kids: Vec<Object> = (0..3).map(|_| doc.add_object(page.clone()).into()).collect();
        doc.set_object(
            pages_id,
            dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 3 },
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);

        doc.replace_text(1, "NAME", "Anna", None).unwrap();
        doc.replace_text(2, "NAME", "Ben", None).unwrap();

        let texts = [1, 2, 3].map(|page| doc.extract_text(&[page]).unwrap());
        assert_eq!(texts.each_ref().map(|text| text.trim()), ["Anna", "Ben", "NAME"]);

        // The last page is the only one left with the stream, so that is changed in place.
        let objects = doc.objects.len();
        doc.replace_text(3, "NAME", "Cleo", None).unwrap();
        assert_eq!(doc.extract_text(&[3]).unwrap().trim(), "Cleo");
        assert_eq!(doc.objects.len(), objects);
    }
}
