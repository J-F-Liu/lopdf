//! Public functions called with arguments a document would not normally produce, found by
//! fuzzing (#615).

use lopdf::encryption::DecryptionError;
use lopdf::encryption::crypt_filters::{CryptFilter, Rc4CryptFilter};
use lopdf::xref::XrefEntry;
use lopdf::{Bookmark, Document, Object};

#[test]
fn renumber_from_zero() {
    let mut doc = Document::default();
    doc.renumber_objects_with(0);
    assert_eq!(doc.max_id, 0);

    doc.add_object(Object::Null);
    doc.add_object(Object::Null);
    doc.renumber_objects_with(0);
    assert_eq!(doc.objects.keys().copied().collect::<Vec<_>>(), [(0, 0), (1, 0)]);
    assert_eq!(doc.max_id, 1);
}

#[test]
fn renumber_up_to_the_last_object_number() {
    let mut doc = Document::default();
    doc.add_object(Object::Integer(1));
    doc.add_object(Object::Integer(2));
    doc.renumber_objects_with(u32::MAX - 1);
    assert_eq!(doc.objects[&(u32::MAX - 1, 0)], Object::Integer(1));
    assert_eq!(doc.objects[&(u32::MAX, 0)], Object::Integer(2));
    assert_eq!(doc.max_id, u32::MAX);
}

#[test]
#[should_panic(expected = "object")]
fn renumber_past_the_last_object_number() {
    let mut doc = Document::default();
    doc.add_object(Object::Null);
    doc.add_object(Object::Null);
    doc.renumber_objects_with(u32::MAX);
}

#[test]
fn outline_skips_children_that_were_never_added() {
    let mut doc = Document::default();
    let mut bookmark = Bookmark::new("Parent".to_string(), [0.0; 3], 0, (1, 0));
    bookmark.children = vec![99];
    let parent = doc.add_bookmark(bookmark, None);
    doc.add_bookmark(Bookmark::new("Child".to_string(), [0.0; 3], 0, (1, 0)), Some(parent));

    let outline_id = doc.build_outline().unwrap();
    let outline = doc.get_dictionary(outline_id).unwrap();
    assert_eq!(outline.get(b"Count").unwrap().as_i64().unwrap(), 1);

    let item = doc
        .get_dictionary(outline.get(b"First").unwrap().as_reference().unwrap())
        .unwrap();
    assert_eq!(item.get(b"Count").unwrap().as_i64().unwrap(), 1);
    assert_eq!(item.get(b"First").unwrap(), item.get(b"Last").unwrap());
    let child = doc
        .get_dictionary(item.get(b"First").unwrap().as_reference().unwrap())
        .unwrap();
    assert_eq!(child.get(b"Title").unwrap().as_str().unwrap(), b"Child");
}

#[test]
fn xref_fields_wider_than_eight_bytes_are_zero_padded() {
    let entry = XrefEntry::Compressed {
        container: 0x0102_0304,
        index: 5,
    };
    let mut expected = vec![2];
    expected.extend([0, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
    expected.extend([0, 5]);
    assert_eq!(entry.encode_for_xref_stream(&[1, 10, 2]), expected);
}

#[test]
fn rc4_filter_rejects_keys_it_cannot_use() {
    for key in [vec![], vec![0; 257]] {
        assert!(matches!(
            Rc4CryptFilter.encrypt(&key, b"text"),
            Err(DecryptionError::InvalidKeyLength)
        ));
        assert!(matches!(
            Rc4CryptFilter.decrypt(&key, b"text"),
            Err(DecryptionError::InvalidKeyLength)
        ));
    }
    let encrypted = Rc4CryptFilter.encrypt(b"key", b"text").unwrap();
    assert_eq!(Rc4CryptFilter.decrypt(b"key", &encrypted).unwrap(), b"text");
}

#[test]
fn try_renumber_past_overflow_errors_without_mutating_the_document() {
    let mut doc = Document::default();
    doc.add_object(Object::Integer(1));
    doc.add_object(Object::Integer(2));
    let before_objects = doc.objects.clone();
    let before_max_id = doc.max_id;

    assert!(matches!(
        doc.try_renumber_objects_with(u32::MAX),
        Err(lopdf::Error::ObjectIdOverflow)
    ));
    assert_eq!(doc.objects, before_objects);
    assert_eq!(doc.max_id, before_max_id);

    doc.try_renumber_objects_with(10).unwrap();
    assert_eq!(doc.objects.keys().copied().collect::<Vec<_>>(), [(10, 0), (11, 0)]);
}

#[cfg(feature = "font_embedding")]
#[test]
fn font_data_try_new_rejects_invalid_bytes_without_panicking() {
    assert!(lopdf::FontData::try_new(b"not a truetype font", "bad".to_string()).is_err());
}
