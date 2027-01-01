//! `extract_text` takes page numbers, which count the pages in the order of the page tree, as
//! `get_pages` does. The numbers have to hold for a tree with broken, repeated or cyclic kids and
//! with wrong `/Count` entries, and for any order of the requested numbers.

use lopdf::{Dictionary, Document, Error, Object, ObjectId, Stream, dictionary};

fn add_page(doc: &mut Document, parent: ObjectId, text: &str) -> Object {
    let content = format!("BT /F1 12 Tf ({text}) Tj ET");
    let content_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    doc.add_object(dictionary! { "Type" => "Page", "Parent" => parent, "Contents" => content_id })
        .into()
}

/// Pages 1 to 7 are A, B, C, a missing object, B again, C again and D.
fn document_with_broken_page_tree() -> Document {
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let branch = doc.new_object_id();
    let missing = doc.new_object_id();
    let empty = doc.add_object(dictionary! { "Type" => "Pages", "Kids" => Vec::<Object>::new(), "Count" => 100 });
    let not_a_page = doc.add_object(dictionary! { "Type" => "Font" });
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });

    let a = add_page(&mut doc, root, "A");
    let b = add_page(&mut doc, branch, "B");
    let c = add_page(&mut doc, branch, "C");
    let d = add_page(&mut doc, root, "D");

    doc.objects.insert(
        branch,
        dictionary! { "Type" => "Pages", "Parent" => root, "Kids" => vec![b, c], "Count" => -1 }.into(),
    );
    doc.objects.insert(
        root,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![
                a, empty.into(), branch.into(), not_a_page.into(), missing.into(), Object::Null, branch.into(), d,
            ],
            "Count" => 2,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }
        .into(),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);
    doc
}

#[test]
fn a_page_number_counts_the_pages_of_a_broken_tree() {
    let doc = document_with_broken_page_tree();
    assert_eq!(doc.get_pages().len(), 7);

    let texts: Vec<_> = (1..=7).map(|number| doc.extract_text(&[number]).unwrap()).collect();

    assert_eq!(texts, ["A\n", "B\n", "C\n", "", "B\n", "C\n", "D\n"]);
}

#[test]
fn the_text_follows_the_order_of_the_requested_numbers() {
    let doc = document_with_broken_page_tree();

    assert_eq!(doc.extract_text(&[7, 2, 2, 1]).unwrap(), "D\nB\nB\nA\n");
    assert_eq!(doc.extract_text(&[]).unwrap(), "");
}

#[test]
fn a_number_without_a_page_is_an_error_in_its_place() {
    let doc = document_with_broken_page_tree();

    let chunks = doc.extract_text_chunks(&[8, 1, 0, u32::MAX]);

    assert_eq!(chunks.len(), 4);
    assert!(matches!(chunks[0], Err(Error::PageNumberNotFound(8))));
    assert_eq!(chunks[1].as_ref().unwrap(), "A\n");
    assert!(matches!(chunks[2], Err(Error::PageNumberNotFound(0))));
    assert!(matches!(chunks[3], Err(Error::PageNumberNotFound(u32::MAX))));
}

#[test]
fn a_cyclic_page_tree_has_the_pages_of_get_pages() {
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let a = add_page(&mut doc, root, "A");
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });
    doc.objects.insert(
        root,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![a, root.into()],
            "Count" => 2,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }
        .into(),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);

    let count = doc.get_pages().len() as u32;

    assert!(count > 1);
    assert_eq!(doc.extract_text(&[count]).unwrap(), "A\n");
    assert!(matches!(
        doc.extract_text(&[count + 1]),
        Err(Error::PageNumberNotFound(number)) if number == count + 1
    ));
}
