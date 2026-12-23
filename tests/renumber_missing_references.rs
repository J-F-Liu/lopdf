//! A reference to a missing object must not point at another object after renumbering.

use lopdf::{Document, Object, dictionary};

#[test]
fn renumbering_turns_a_missing_reference_into_null() {
    let mut doc = Document::with_version("1.7");
    let pages_id = (1, 0);
    let pages = dictionary! { "Type" => "Pages", "Kids" => Vec::<Object>::new(), "Count" => 0 };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    // There is no object 3, but renumbering gives that number to the font.
    let catalog =
        dictionary! { "Type" => "Catalog", "Pages" => pages_id, "Metadata" => (3, 0), "Extra" => vec![(9, 0).into()] };
    doc.objects.insert((2, 0), Object::Dictionary(catalog));
    doc.objects
        .insert((5, 0), Object::Dictionary(dictionary! { "Type" => "Font" }));
    doc.trailer.set("Root", (2, 0));
    doc.trailer.set("Font", (5, 0));

    doc.renumber_objects();

    let catalog = doc.catalog().unwrap();
    assert_eq!(catalog.get(b"Metadata").unwrap(), &Object::Null);
    assert_eq!(catalog.get(b"Extra").unwrap().as_array().unwrap(), &[Object::Null]);
    assert_eq!(catalog.get(b"Pages").unwrap().as_reference().unwrap(), (1, 0));
    assert_eq!(doc.trailer.get(b"Font").unwrap().as_reference().unwrap(), (3, 0));
}
