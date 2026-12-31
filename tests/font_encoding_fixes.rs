//! Font encoding edge cases for `/Type` references and `/Differences` glyph names.

#![cfg(not(feature = "async"))]

use lopdf::{Document, Object, Stream, dictionary};

fn document_with_font(font_dict: lopdf::Dictionary, content: &[u8]) -> Document {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(font_dict);
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc
}

#[test]
fn indirect_font_type_name_is_accepted() {
    let mut doc = Document::with_version("1.7");
    let font_type_id = doc.add_object(Object::Name(b"Font".to_vec()));
    let font_id = doc.add_object(dictionary! {
        "Type" => font_type_id,
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let font = doc.get_dictionary(font_id).unwrap();
    assert!(font.get_font_encoding(&doc).is_ok());
}

#[test]
fn surrogate_uni_name_does_not_swallow_character() {
    let doc = document_with_font(
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => dictionary! {
                "BaseEncoding" => "WinAnsiEncoding",
                "Differences" => vec![65.into(), Object::Name(b"uniD800".to_vec())],
            },
        },
        b"BT /F1 12 Tf <41> Tj ET",
    );

    // `uniD800` is a surrogate, not a Unicode scalar value: leave code 65 to WinAnsi (`A`).
    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "A");
}

#[test]
fn legacy_cjk_predefined_font_replace_text_uses_matching_encoding() {
    let mut doc = document_with_font(
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "HYGoThic-Medium",
            "Encoding" => "KSCms-UHC-H",
        },
        b"BT /F1 12 Tf <C7D1B1DB> Tj ET",
    );

    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "한글");
    doc.replace_text(1, "한글", "가나", None).unwrap();
    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "가나");
}

#[test]
fn triangle_glyph_names_point_the_way_they_say() {
    let mut doc = document_with_font(
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "MSAM10",
            "Encoding" => dictionary! {
                "Differences" => vec![65.into(), "triangleleft".into(), "triangleright".into()],
            },
        },
        b"BT /F1 12 Tf <4142> Tj ET",
    );

    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "\u{25c1}\u{25b7}");
    doc.replace_text(1, "\u{25c1}\u{25b7}", "\u{25b7}\u{25c1}", None)
        .unwrap();
    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "\u{25b7}\u{25c1}");
}
