//! `/Size` in the trailer of a cross-reference table is one more than the highest object
//! number in the table, also when the document no longer has the object with its highest number.

use lopdf::xref::XrefType;
use lopdf::{Document, EncryptionState, EncryptionVersion, Object, Permissions, dictionary};

fn document() -> Document {
    let mut doc = Document::with_version("1.5");
    doc.reference_table.cross_reference_type = XrefType::CrossReferenceTable;
    doc.trailer.set(
        "ID",
        vec![
            Object::string_literal(b"0123456789abcdef"),
            Object::string_literal(b"fedcba9876543210"),
        ],
    );
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.set_object(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 },
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc
}

fn save(doc: &mut Document) -> Vec<u8> {
    let mut file = Vec::new();
    doc.save_to(&mut file).unwrap();
    file
}

/// The `/Size` that `file` states.
fn size(file: &[u8]) -> u32 {
    let text = String::from_utf8_lossy(file);
    let trailer = &text[text.rfind("trailer").unwrap()..];
    let size = &trailer[trailer.find("/Size ").unwrap() + "/Size ".len()..];
    size[..size.find(|c: char| !c.is_ascii_digit()).unwrap()]
        .parse()
        .unwrap()
}

#[test]
fn a_decrypted_document_does_not_count_its_encryption_dictionary() {
    let mut doc = document();
    let highest = doc.max_id;
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "",
        key_length: 128,
        permissions: Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    let encrypted = save(&mut doc);
    assert_eq!(size(&encrypted), highest + 2);

    let mut decrypted = Document::load_mem(&encrypted).unwrap();
    assert!(!decrypted.is_encrypted());
    assert_eq!(size(&save(&mut decrypted)), highest + 1);
}

#[test]
fn a_document_does_not_count_an_object_deleted_from_its_end() {
    let mut doc = document();
    let highest = doc.max_id;
    let id = doc.add_object(dictionary! { "Type" => "Metadata" });
    assert_eq!(size(&save(&mut doc)), highest + 2);

    doc.delete_object(id);
    assert_eq!(size(&save(&mut doc)), highest + 1);
}
