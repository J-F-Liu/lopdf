use lopdf::xref::XrefType;
use lopdf::{Document, Object, Stream, dictionary};

#[cfg(not(feature = "async"))]
use lopdf::LoadOptions;

/// A document with one page per entry of `texts`, each page showing its text,
/// and the trailer `/ID` that encryption requires.
fn document_with_pages(texts: &[&str]) -> Document {
    let mut doc = Document::with_version("1.5");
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

    let kids: Vec<Object> = texts
        .iter()
        .map(|text| {
            let content = format!("BT\n/F1 12 Tf\n100 700 Td\n({text}) Tj\nET\n");
            let contents_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            Object::Reference(doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "Contents" => contents_id,
            }))
        })
        .collect();

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => texts.len() as i64,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc
}

/// Encrypts `doc` in place, ready to be saved.
fn encrypt(doc: &mut Document, owner_password: &str, user_password: &str) {
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: doc,
        owner_password,
        user_password,
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
}

/// The content stream of every page, in page order.
#[cfg(not(feature = "async"))]
fn content_streams(doc: &Document) -> Vec<lopdf::ObjectId> {
    doc.get_pages()
        .values()
        .map(|page| doc.get_page_contents(*page)[0])
        .collect()
}

/// The text of every page, concatenated.
fn extract_text(doc: &Document) -> String {
    let page_numbers: Vec<u32> = doc.get_pages().keys().copied().collect();
    doc.extract_text(&page_numbers).unwrap()
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_encrypted_pdf_from_assets() {
    let doc = Document::load("assets/encrypted.pdf").unwrap();

    assert!(
        !doc.is_encrypted(),
        "Document should not appear encrypted after decryption"
    );
    assert!(doc.encryption_state.is_some());

    let pages = doc.get_pages();
    assert_eq!(pages.len(), 1, "Should have exactly one page");

    let text = extract_text(&doc);
    assert!(text.contains("USCIS"), "Should contain USCIS text from the form");
    assert!(text.contains("Form G-1145"), "Should contain form number");

    assert!(doc.trailer.get(b"Root").is_ok(), "Trailer should have Root entry");
    assert!(
        doc.trailer.get(b"Encrypt").is_err(),
        "Encrypt entry should be removed after decryption"
    );
    assert!(doc.trailer.get(b"Info").is_ok(), "Trailer should have Info entry");
}

#[cfg(not(feature = "async"))]
#[test]
fn test_decrypt_pdf_with_empty_password() {
    let mut doc = document_with_pages(&["Hello, Encrypted World!"]);
    encrypt(&mut doc, "", "");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_encrypted.pdf");
    doc.save(&path).unwrap();

    // An empty password opens the document without any hint from the caller.
    let loaded_doc = Document::load(&path).unwrap();

    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 1);
    assert!(extract_text(&loaded_doc).contains("Hello, Encrypted World!"));
}

#[cfg(feature = "async")]
#[tokio::test]
async fn test_decrypt_pdf_with_empty_password_async() {
    let mut doc = document_with_pages(&["Hello, Async Encrypted World!"]);
    encrypt(&mut doc, "", "");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_encrypted_async.pdf");
    doc.save(&path).unwrap();

    let loaded_doc = Document::load(&path).await.unwrap();

    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 1);
    assert!(extract_text(&loaded_doc).contains("Hello, Async Encrypted World!"));
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_correct_password() {
    let mut doc = document_with_pages(&["Password Protected Content!"]);
    encrypt(&mut doc, "owner_secret", "user_secret");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_password_protected.pdf");
    doc.save(&path).unwrap();

    // The empty password does not open the document, but it is still readable.
    let loaded_without_password = Document::load(&path).unwrap();
    assert!(
        loaded_without_password.is_encrypted(),
        "Should still appear encrypted when auth fails"
    );

    let loaded_with_password = Document::load_with_password(&path, "user_secret").unwrap();
    assert!(
        !loaded_with_password.is_encrypted(),
        "Should not appear encrypted after successful decryption"
    );
    assert!(loaded_with_password.encryption_state.is_some());
    assert_eq!(loaded_with_password.get_pages().len(), 1);
    assert!(extract_text(&loaded_with_password).contains("Password Protected Content!"));
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_owner_password_recovers_correct_content() {
    // The owner and user passwords are independent and either opens the document, but the file
    // key (Algorithm 2) is always derived from the *user* password. Deriving it from the literal
    // owner password yields a wrong key that still parses, since structure is never encrypted.
    let mut doc = document_with_pages(&["Password Protected Content!"]);
    encrypt(&mut doc, "owner_secret", "user_secret");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_owner_password.pdf");
    doc.save(&path).unwrap();

    // Load with the OWNER password, not the user password.
    let loaded = Document::load_with_password(&path, "owner_secret").unwrap();
    assert!(
        !loaded.is_encrypted(),
        "Should not appear encrypted after successful owner-password decryption"
    );
    assert_eq!(loaded.get_pages().len(), 1);

    // Only the decrypted *content* reveals a wrong key.
    assert!(
        extract_text(&loaded).contains("Password Protected Content!"),
        "Owner-password decryption must recover the same content as user-password \
         decryption, not garbage derived from the literal owner password"
    );
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_rejected_passwords() {
    let mut doc = document_with_pages(&[]);
    encrypt(&mut doc, "secret", "secret");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_rejected_passwords.pdf");
    doc.save(&path).unwrap();

    for password in ["wrong_password", ""] {
        let result = Document::load_with_password(&path, password);
        assert!(
            matches!(result, Err(lopdf::Error::InvalidPassword)),
            "{password:?} should be rejected, got {result:?}"
        );
    }
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_non_ascii_password() {
    // R2-R4 passwords are converted to PDFDocEncoding before use, so their bytes differ from
    // the UTF-8 the caller passes in as soon as they contain a non-ASCII character.
    let mut doc = document_with_pages(&["Non-ASCII Password!"]);
    encrypt(&mut doc, "pröprietär", "geheimnis-ä");

    let mut buffer = Vec::new();
    doc.save_to(&mut buffer).unwrap();

    for password in ["geheimnis-ä", "pröprietär"] {
        let loaded = Document::load_mem_with_options(&buffer, LoadOptions::with_password(password)).unwrap();
        assert!(!loaded.is_encrypted(), "{password:?} should open the document");
        assert!(extract_text(&loaded).contains("Non-ASCII Password!"));
    }
}

#[cfg(all(not(feature = "async"), feature = "saslprep"))]
#[test]
fn test_load_with_password_saslprep_password() {
    use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // R6 passwords are normalized with SASLprep, which maps the "ﬁ" ligature to "fi".
    let mut doc = document_with_pages(&["SASLprep Password!"]);
    let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
        file_encryption_key: &[7u8; 32],
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner-\u{FB01}le",
        user_password: "user-\u{FB01}le",
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();

    let mut buffer = Vec::new();
    doc.save_to(&mut buffer).unwrap();

    for password in ["user-\u{FB01}le", "owner-\u{FB01}le", "user-file"] {
        let loaded = Document::load_mem_with_options(&buffer, LoadOptions::with_password(password)).unwrap();
        assert!(!loaded.is_encrypted(), "{password:?} should open the document");
        assert!(extract_text(&loaded).contains("SASLprep Password!"));
    }
}

#[cfg(all(not(feature = "async"), not(feature = "saslprep")))]
#[test]
fn test_load_with_password_without_saslprep_uses_the_password_as_given() {
    use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // Without the saslprep feature R6 passwords are not normalized: the "ﬁ" ligature stays one, so
    // only the password as it was set opens the document, and a caller that wants SASLprep applies
    // it before.
    let mut doc = document_with_pages(&["Password As Given!"]);
    let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
        file_encryption_key: &[7u8; 32],
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner-\u{FB01}le",
        user_password: "user-\u{FB01}le",
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();

    let mut buffer = Vec::new();
    doc.save_to(&mut buffer).unwrap();

    for password in ["user-\u{FB01}le", "owner-\u{FB01}le"] {
        let loaded = Document::load_mem_with_options(&buffer, LoadOptions::with_password(password)).unwrap();
        assert!(!loaded.is_encrypted(), "{password:?} should open the document");
        assert!(extract_text(&loaded).contains("Password As Given!"));
    }
    let result = Document::load_mem_with_options(&buffer, LoadOptions::with_password("user-file"));
    assert!(
        matches!(result, Err(lopdf::Error::InvalidPassword)),
        "\"user-file\" should be rejected, got {result:?}"
    );
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_mem_with_password() {
    let mut doc = document_with_pages(&["Memory Loaded!"]);
    encrypt(&mut doc, "mem_owner", "mem_user");

    let mut buffer = Vec::new();
    doc.save_to(&mut buffer).unwrap();

    let loaded_doc = Document::load_mem_with_options(&buffer, LoadOptions::with_password("mem_user")).unwrap();
    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 1);
}

#[cfg(feature = "async")]
#[tokio::test]
async fn test_load_with_password_async() {
    let mut doc = document_with_pages(&["Async Password Protected!"]);
    encrypt(&mut doc, "async_owner", "async_user");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_async_password.pdf");
    doc.save(&path).unwrap();

    let loaded_doc = Document::load_with_password(&path, "async_user").await.unwrap();
    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 1);
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_multipage_roundtrip() {
    let texts = ["Page 1 Content!", "Page 2 Content!", "Page 3 Content!"];
    let mut doc = document_with_pages(&texts);

    let temp_dir = tempfile::tempdir().unwrap();
    let unencrypted_path = temp_dir.path().join("multipage_unencrypted.pdf");
    doc.save(&unencrypted_path).unwrap();
    let unencrypted_size = std::fs::metadata(&unencrypted_path).unwrap().len();

    encrypt(&mut doc, "owner_password", "test_password");
    let encrypted_path = temp_dir.path().join("multipage_encrypted.pdf");
    doc.save(&encrypted_path).unwrap();

    let mut loaded_doc = Document::load_with_password(&encrypted_path, "test_password").unwrap();
    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 3);

    let text = extract_text(&loaded_doc);
    for expected in texts {
        assert!(text.contains(expected), "Should contain {expected:?}, got {text:?}");
    }

    // Saving a decrypted document keeps its content: a round-trip through the
    // writer used to shrink a 197 KB file to a few hundred bytes.
    let resaved_path = temp_dir.path().join("multipage_resaved.pdf");
    loaded_doc.save(&resaved_path).unwrap();
    assert!(
        std::fs::metadata(&resaved_path).unwrap().len() > unencrypted_size / 2,
        "Re-saved file is unexpectedly small"
    );

    let reloaded = Document::load(&resaved_path).unwrap();
    assert_eq!(reloaded.get_pages().len(), 3);
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_with_compressed_streams() {
    let mut doc = document_with_pages(&["Compressed Page 1!", "Compressed Page 2!"]);
    for content_id in content_streams(&doc) {
        let Object::Stream(stream) = doc.get_object_mut(content_id).unwrap() else {
            unreachable!("page contents are streams");
        };
        stream.compress().unwrap();
    }
    encrypt(&mut doc, "owner_secret", "user_secret");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_compressed_encrypted.pdf");
    doc.save(&path).unwrap();

    let loaded_doc = Document::load_with_password(&path, "user_secret").unwrap();
    assert!(
        !loaded_doc.is_encrypted(),
        "Should not appear encrypted after decryption"
    );
    assert!(loaded_doc.encryption_state.is_some());
    assert_eq!(loaded_doc.get_pages().len(), 2);
    assert!(extract_text(&loaded_doc).contains("Compressed Page 1!"));
}

#[cfg(not(feature = "async"))]
#[test]
fn test_load_with_password_stream_with_endobj_bytes() {
    // Binary stream data may contain "endobj", which must not be mistaken for
    // the end of the stream.
    let mut doc = document_with_pages(&["Test"]);
    let Object::Stream(stream) = doc.get_object_mut(content_streams(&doc)[0]).unwrap() else {
        unreachable!("page contents are streams");
    };
    stream.content.extend_from_slice(b"endobj fake marker");

    let second_obj_id = doc.new_object_id();
    doc.objects.insert(second_obj_id, Object::Integer(42));
    encrypt(&mut doc, "owner_secret", "user_secret");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_stream_with_endobj.pdf");
    doc.save(&path).unwrap();

    let loaded_doc = Document::load_with_password(&path, "user_secret").unwrap();
    assert!(
        loaded_doc.get_object(second_obj_id).is_ok(),
        "Object behind the stream should be loaded"
    );
}

#[cfg(not(feature = "async"))]
#[test]
fn test_was_encrypted_method() {
    let mut doc = document_with_pages(&["Hello, Encrypted World!"]);
    assert!(!doc.is_encrypted(), "Unencrypted doc should not be encrypted");
    assert!(!doc.was_encrypted(), "Unencrypted doc was not originally encrypted");

    encrypt(&mut doc, "owner", "user");
    assert!(doc.is_encrypted(), "Should be encrypted after encrypt()");

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_was_encrypted.pdf");
    doc.save(&path).unwrap();

    // After loading with the correct password the document is decrypted, but
    // it remembers that it was originally encrypted.
    let loaded = Document::load_with_password(&path, "user").unwrap();
    assert!(!loaded.is_encrypted(), "Should not appear encrypted after decryption");
    assert!(loaded.was_encrypted(), "Should remember it was originally encrypted");

    let loaded_locked = Document::load(&path).unwrap();
    assert!(
        loaded_locked.is_encrypted(),
        "Should still appear encrypted without password"
    );
    assert!(
        !loaded_locked.was_encrypted(),
        "encryption_state not set when auth failed"
    );
}

/// A document whose empty user password opens it is decrypted while loading, so a caller
/// that then calls `decrypt` unconditionally must not decrypt the plaintext a second time:
/// with RC4 that turns the content back into ciphertext and every page renders blank.
#[test]
fn test_decrypt_is_idempotent_after_loading_with_an_empty_user_password() {
    let mut doc = document_with_pages(&["Opened by the empty password!"]);
    for object in doc.objects.values_mut() {
        if let Object::Stream(stream) = object {
            stream.compress().unwrap();
        }
    }
    encrypt(&mut doc, "owner", "");

    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let mut loaded = Document::load_mem(&bytes).unwrap();
    assert!(!loaded.is_encrypted(), "loading already decrypted the document");
    assert!(loaded.was_encrypted());
    assert!(extract_text(&loaded).contains("Opened by the empty password!"));

    loaded.decrypt("").unwrap();
    loaded.decrypt_raw(b"").unwrap();

    assert!(!loaded.is_encrypted());
    assert!(extract_text(&loaded).contains("Opened by the empty password!"));

    let mut saved = Vec::new();
    loaded.save_to(&mut saved).unwrap();
    let reopened = Document::load_mem(&saved).unwrap();
    assert!(extract_text(&reopened).contains("Opened by the empty password!"));
}

#[test]
fn test_decrypt_rejects_a_document_that_was_never_encrypted() {
    let mut doc = document_with_pages(&["Plaintext!"]);

    assert!(matches!(doc.decrypt(""), Err(lopdf::Error::NotEncrypted)));
    assert!(matches!(doc.decrypt_raw(b""), Err(lopdf::Error::NotEncrypted)));
}

fn locked_bytes() -> Vec<u8> {
    let mut doc = document_with_pages(&["locked"]);
    encrypt(&mut doc, "owner", "user");
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn test_decrypt_after_load_without_password() {
    let bytes = locked_bytes();
    let expected = Document::load_mem_with_options(&bytes, lopdf::LoadOptions::with_password("user")).unwrap();

    let mut doc = Document::load_mem(&bytes).unwrap();
    assert!(doc.is_encrypted());
    doc.decrypt("user").unwrap();

    assert_eq!(format!("{:?}", doc.objects), format!("{:?}", expected.objects));
}

#[test]
fn test_decrypt_after_load_with_a_filter_that_drops_dictionaries() {
    fn only_streams(id: (u32, u16), object: &mut Object) -> Option<((u32, u16), Object)> {
        object.as_stream().is_ok().then(|| (id, object.clone()))
    }
    let options = lopdf::LoadOptions {
        filter: Some(only_streams),
        ..Default::default()
    };

    let mut doc = Document::load_mem_with_options(&locked_bytes(), options).unwrap();
    doc.decrypt("user").unwrap();

    let content = doc.objects.values().find_map(|object| object.as_stream().ok()).unwrap();
    assert!(content.content.windows(8).any(|window| window == b"(locked)"));
}

/// PDF syntax for the few object types in the file below.
fn syntax(object: &Object) -> Vec<u8> {
    match object {
        Object::Integer(value) => value.to_string().into_bytes(),
        Object::Boolean(value) => value.to_string().into_bytes(),
        Object::Name(name) => [b"/".as_slice(), name].concat(),
        Object::String(bytes, _) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
            format!("<{hex}>").into_bytes()
        }
        Object::Reference((number, generation)) => format!("{number} {generation} R").into_bytes(),
        Object::Array(items) => {
            let items: Vec<_> = items.iter().map(syntax).collect();
            [b"[".as_slice(), &items.join(&b' '), b"]"].concat()
        }
        Object::Dictionary(dict) => {
            let entries: Vec<_> = dict
                .iter()
                .map(|(key, value)| [b"/".as_slice(), key, b" ", &syntax(value)].concat())
                .collect();
            [b"<<".as_slice(), &entries.join(&b' '), b">>"].concat()
        }
        other => panic!("no syntax for {other:?}"),
    }
}

/// An encrypted file with an incremental update, as a viewer appends it: the
/// update holds a new copy of object 5 in a second object stream, and frees
/// object 6.
fn locked_bytes_with_an_updated_object_stream() -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let id = Object::string_literal(b"0123456789abcdef");
    doc.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "user",
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();

    let object_stream = |number: u32, members: &[(u32, &str)]| {
        let mut index = String::new();
        let mut body = String::new();
        for (member, value) in members {
            index.push_str(&format!("{member} {} ", body.len()));
            body.push_str(value);
            body.push(' ');
        }
        let dict = dictionary! { "Type" => "ObjStm", "N" => members.len() as i64, "First" => index.len() as i64 };
        let mut object = Object::Stream(Stream::new(dict, format!("{index}{body}").into_bytes()));
        lopdf::encryption::encrypt_object(&state, (number, 0), &mut object).unwrap();
        object
    };

    // `save_to` drops object and cross-reference streams, so the file is written by hand.
    let write = |file: &mut Vec<u8>, number: u32, object: &Object| {
        let offset = file.len();
        file.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        match object {
            Object::Stream(stream) => {
                let mut dict = stream.dict.clone();
                dict.set("Length", stream.content.len() as i64);
                file.extend(syntax(&Object::Dictionary(dict)));
                file.extend_from_slice(b"stream\n");
                file.extend_from_slice(&stream.content);
                file.extend_from_slice(b"\nendstream");
            }
            other => file.extend(syntax(other)),
        }
        file.extend_from_slice(b"\nendobj\n");
        offset as u32
    };
    let mut file = b"%PDF-1.5\n".to_vec();
    // Entries are (type, offset or container, index).
    let write_xref = |file: &mut Vec<u8>, number: u32, entries: &[(u32, u8, u32)], prev: Option<u32>| {
        let offset = file.len() as u32;
        let mut data = Vec::new();
        let mut index = Vec::new();
        for &(entry, kind, value) in entries.iter().chain([(number, 1, offset)].iter()) {
            data.push(kind);
            data.extend_from_slice(&value.to_be_bytes());
            data.push(0);
            index.extend([Object::from(entry as i64), 1.into()]);
        }
        let mut dict = dictionary! {
            "Type" => "XRef",
            "Size" => 11,
            "W" => vec![1.into(), 4.into(), 1.into()],
            "Index" => index,
            "Root" => (1, 0),
            "Encrypt" => (7, 0),
            "ID" => doc.trailer.get(b"ID").unwrap().clone(),
        };
        if let Some(prev) = prev {
            dict.set("Prev", prev as i64);
        }
        write(file, number, &Object::Stream(Stream::new(dict, data)));
        offset
    };

    let catalog = Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => (2, 0) });
    let pages = Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => 0 });
    let catalog = write(&mut file, 1, &catalog);
    let pages = write(&mut file, 2, &pages);
    let first = write(&mut file, 3, &object_stream(3, &[(5, "(old)"), (6, "(deleted)")]));
    let encrypt = write(&mut file, 7, &Object::Dictionary(state.encode().unwrap()));
    let prev = write_xref(
        &mut file,
        8,
        &[
            (1, 1, catalog),
            (2, 1, pages),
            (3, 1, first),
            (5, 2, 3),
            (6, 2, 3),
            (7, 1, encrypt),
        ],
        None,
    );
    file.extend_from_slice(format!("startxref\n{prev}\n%%EOF\n").as_bytes());

    let second = write(&mut file, 9, &object_stream(9, &[(5, "(new)")]));
    let last = write_xref(&mut file, 10, &[(5, 2, 9), (6, 0, 0), (9, 1, second)], Some(prev));
    file.extend_from_slice(format!("startxref\n{last}\n%%EOF\n").as_bytes());
    file
}

#[test]
fn test_decrypt_skips_outdated_copies_in_object_streams() {
    let bytes = locked_bytes_with_an_updated_object_stream();

    let mut doc = Document::load_mem(&bytes).unwrap();
    doc.decrypt("user").unwrap();

    assert_eq!(doc.get_object((5, 0)).unwrap().as_str().unwrap(), b"new");
    assert!(doc.get_object((6, 0)).is_err(), "a deleted object came back");

    let expected = Document::load_mem_with_options(&bytes, lopdf::LoadOptions::with_password("user")).unwrap();
    assert_eq!(expected.get_object((5, 0)).unwrap().as_str().unwrap(), b"new");
    assert!(expected.get_object((6, 0)).is_err());
}

/// An encrypted document whose `/Encrypt` entry is the dictionary itself, not a reference to it.
/// This is how MuPDF writes encrypted files.
#[cfg(not(feature = "async"))]
fn document_with_direct_encrypt_dictionary(user_password: &str) -> Document {
    let mut doc = document_with_pages(&["Direct dictionary"]);
    let info_id = doc.add_object(dictionary! { "Title" => Object::string_literal("A title") });
    doc.trailer.set("Info", info_id);
    encrypt(&mut doc, "owner", user_password);

    let encrypt_id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference).unwrap();
    let dictionary = doc.objects.remove(&encrypt_id).unwrap();
    doc.trailer.set("Encrypt", dictionary);
    doc
}

#[cfg(not(feature = "async"))]
#[test]
fn load_document_with_direct_encrypt_dictionary() {
    let mut buffer = Vec::new();
    document_with_direct_encrypt_dictionary("")
        .save_to(&mut buffer)
        .unwrap();

    let doc = Document::load_mem(&buffer).unwrap();
    assert!(!doc.is_encrypted());
    assert!(doc.was_encrypted());
    assert!(extract_text(&doc).contains("Direct dictionary"));

    let metadata = Document::load_metadata_mem(&buffer).unwrap();
    assert_eq!(metadata.title.as_deref(), Some("A title"));
}

#[cfg(not(feature = "async"))]
#[test]
fn decrypt_document_with_direct_encrypt_dictionary() {
    let mut buffer = Vec::new();
    document_with_direct_encrypt_dictionary("secret")
        .save_to(&mut buffer)
        .unwrap();

    let doc = Document::load_mem_with_options(&buffer, LoadOptions::with_password("secret")).unwrap();
    assert!(extract_text(&doc).contains("Direct dictionary"));

    let mut doc = Document::load_mem(&buffer).unwrap();
    assert!(doc.is_encrypted());
    assert!(doc.decrypt("wrong").is_err());
    doc.decrypt("secret").unwrap();
    assert!(!doc.is_encrypted());
    assert!(extract_text(&doc).contains("Direct dictionary"));
}

#[cfg(not(feature = "async"))]
#[test]
fn save_modern_keeps_document_with_direct_encrypt_dictionary_readable() {
    let mut buffer = Vec::new();
    document_with_direct_encrypt_dictionary("secret")
        .save_modern(&mut buffer)
        .unwrap();

    let doc = Document::load_mem_with_options(&buffer, LoadOptions::with_password("secret")).unwrap();
    assert!(extract_text(&doc).contains("Direct dictionary"));
}

/// Without the key, the objects in the object streams cannot be taken out, so the streams stay. So
/// do the entries that tell where their objects are, and that object 6 was deleted.
#[test]
fn test_save_keeps_the_object_streams_of_a_locked_document() {
    let bytes = locked_bytes_with_an_updated_object_stream();

    // A hybrid-reference file has a table, which cannot list objects in object streams.
    for xref_type in [XrefType::CrossReferenceStream, XrefType::CrossReferenceTable] {
        let mut doc = Document::load_mem(&bytes).unwrap();
        doc.reference_table.cross_reference_type = xref_type;
        assert!(doc.prune_objects().is_empty());
        let mut saved = Vec::new();
        doc.save_to(&mut saved).unwrap();

        let loaded = Document::load_mem_with_options(&saved, lopdf::LoadOptions::with_password("user")).unwrap();
        let mut decrypted = Document::load_mem(&saved).unwrap();
        decrypted.decrypt("user").unwrap();
        for doc in [loaded, decrypted] {
            assert_eq!(doc.get_object((5, 0)).unwrap().as_str().unwrap(), b"new");
            assert!(doc.get_object((6, 0)).is_err(), "a deleted object came back");
            assert!(doc.catalog().is_ok());
        }
    }
}

#[test]
fn test_decompress_leaves_an_encrypted_document_alone() {
    let mut doc = document_with_pages(&[&"locked ".repeat(20)]);
    doc.compress();
    encrypt(&mut doc, "owner", "user");
    let encrypted = doc.objects.clone();

    doc.decompress();

    assert_eq!(doc.objects, encrypted);
}

#[test]
fn test_load_encrypted_streams_containing_endobj_on_disk() {
    use lopdf::encryption::crypt_filters::{Aes128CryptFilter, CryptFilter, Rc4CryptFilter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // 1. V4 with EncryptMetadata = false and a /Crypt Identity embedded stream:
    //    both streams hold literal "endobj" bytes on disk.
    let mut doc = document_with_pages(&["Hello"]);
    let metadata_bytes = b"<x:xmpmeta>stream mentioning endobj before real end</x:xmpmeta>".to_vec();
    let metadata_id = doc.add_object(Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        metadata_bytes.clone(),
    ));
    let embedded_pdf_bytes = b"%PDF-1.4\n1 0 obj\n<< /A 1 >>\nendobj\n%%EOF\n".to_vec();
    let embedded_id = doc.add_object(Stream::new(
        dictionary! { "Type" => "EmbeddedFile", "Filter" => "Crypt" },
        embedded_pdf_bytes.clone(),
    ));
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: false,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), Arc::new(Aes128CryptFilter) as Arc<dyn CryptFilter>)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "user",
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    assert!(
        bytes
            .windows(metadata_bytes.len())
            .any(|w| w == metadata_bytes.as_slice()),
        "metadata stream should contain literal endobj bytes on disk"
    );

    for strict in [false, true] {
        let loaded = Document::load_mem_with_options(
            &bytes,
            lopdf::LoadOptions {
                password: Some("user".to_string()),
                strict,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("V4 load failed (strict={strict}): {e}"));
        assert_eq!(
            loaded.get_object(metadata_id).unwrap().as_stream().unwrap().content,
            metadata_bytes
        );
        assert_eq!(
            loaded.get_object(embedded_id).unwrap().as_stream().unwrap().content,
            embedded_pdf_bytes
        );
        assert!(extract_text(&loaded).contains("Hello"));
    }

    // 2. RC4-encrypted stream whose ciphertext itself contains the bytes "endobj" on disk.
    let mut doc = document_with_pages(&["Ciphertext"]);
    let stream_id = doc.new_object_id();
    let rc4_state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "user",
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    let on_disk_ciphertext = b"before endobj after";
    let key = Rc4CryptFilter
        .compute_key(rc4_state.file_encryption_key(), stream_id)
        .unwrap();
    // RC4 is symmetric, so encrypting this plaintext puts `on_disk_ciphertext` verbatim in the file.
    let plaintext = Rc4CryptFilter.decrypt(&key, on_disk_ciphertext).unwrap();
    doc.objects.insert(
        stream_id,
        Object::Stream(Stream::new(dictionary! {}, plaintext.clone())),
    );
    doc.encrypt(&rc4_state).unwrap();
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    assert!(
        bytes
            .windows(on_disk_ciphertext.len())
            .any(|w| w == on_disk_ciphertext.as_slice()),
        "encrypted stream ciphertext should contain literal endobj bytes on disk"
    );

    for strict in [false, true] {
        let loaded = Document::load_mem_with_options(
            &bytes,
            lopdf::LoadOptions {
                password: Some("user".to_string()),
                strict,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("RC4 load failed (strict={strict}): {e}"));
        assert_eq!(
            loaded.get_object(stream_id).unwrap().as_stream().unwrap().content,
            plaintext
        );
    }
}

#[test]
fn test_load_encrypted_literal_string_containing_endobj_on_disk() {
    use lopdf::encryption::crypt_filters::{Aes128CryptFilter, CryptFilter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // A signature dictionary's /Contents string is unencrypted (ISO 32000-1 §7.6.2);
    // written as a literal string, its bytes may contain "endobj".
    let mut doc = document_with_pages(&["Signed"]);
    let sig_contents = b"sig-payload-endobj-tail".to_vec();
    let sig_id = doc.add_object(dictionary! {
        "Type" => "Sig",
        "ByteRange" => vec![0.into(), 0.into(), 0.into(), 0.into()],
        "Contents" => Object::string_literal(sig_contents.clone()),
        "Reason" => Object::string_literal("Approved"),
    });
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), Arc::new(Aes128CryptFilter) as Arc<dyn CryptFilter>)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "user",
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    assert!(
        bytes.windows(sig_contents.len()).any(|w| w == sig_contents.as_slice()),
        "signature /Contents should contain literal endobj bytes on disk"
    );

    for strict in [false, true] {
        let loaded = Document::load_mem_with_options(
            &bytes,
            lopdf::LoadOptions {
                password: Some("user".to_string()),
                strict,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("signature load failed (strict={strict}): {e}"));
        let sig = loaded.get_dictionary(sig_id).unwrap();
        assert_eq!(sig.get(b"Contents").unwrap().as_str().unwrap(), sig_contents.as_slice());
        assert_eq!(sig.get(b"Reason").unwrap().as_str().unwrap(), b"Approved");
    }
}

#[test]
fn test_load_encrypted_stream_with_indirect_real_length() {
    use lopdf::encryption::crypt_filters::{Aes128CryptFilter, CryptFilter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // Build an AES-128 encrypted PDF where the page content stream's /Length is an indirect
    // integral real (e.g. "64."), which parser::stream defers via start_position.
    let mut doc = document_with_pages(&["Deferred length"]);
    let content_id = doc.get_page_contents(*doc.get_pages().get(&1).unwrap())[0];
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), Arc::new(Aes128CryptFilter) as Arc<dyn CryptFilter>)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "user",
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();

    let encrypted_len = doc.get_object(content_id).unwrap().as_stream().unwrap().content.len();
    let length_id = doc.add_object(Object::Real(encrypted_len as f64));
    doc.get_object_mut(content_id)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .dict
        .set("Length", Object::Reference(length_id));

    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let loaded = Document::load_mem_with_options(&bytes, lopdf::LoadOptions::with_password("user")).unwrap();
    assert!(extract_text(&loaded).contains("Deferred length"));
}

#[test]
fn test_load_encrypted_object_omitting_endobj() {
    let mut doc = document_with_pages(&["No endobj"]);
    doc.reference_table.cross_reference_type = lopdf::xref::XrefType::CrossReferenceTable;
    let note_id = doc.add_object(dictionary! {
        "Note" => Object::string_literal("still readable"),
    });
    encrypt(&mut doc, "owner", "user");

    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    // Remove the `endobj` from the last object before `xref` (keeping offsets intact by replacing
    // `endobj` with spaces so the xref offset does not shift).
    let xref_pos = bytes.windows(6).rposition(|w| w == b"\nxref\n").unwrap();
    let last_endobj = bytes[..xref_pos].windows(6).rposition(|w| w == b"endobj").unwrap();
    bytes[last_endobj..last_endobj + 6].copy_from_slice(b"      ");

    let loaded = Document::load_mem_with_options(&bytes, lopdf::LoadOptions::with_password("user")).unwrap();
    assert!(extract_text(&loaded).contains("No endobj"));
    assert_eq!(
        loaded
            .get_dictionary(note_id)
            .unwrap()
            .get(b"Note")
            .unwrap()
            .as_str()
            .unwrap(),
        b"still readable"
    );
}
