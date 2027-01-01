//! Identity is predefined for V4/V5 and is also the default when StmF/StrF are absent.

use std::{collections::BTreeMap, sync::Arc};

use lopdf::{
    Document, EncryptionState, EncryptionVersion, Object, Permissions, Stream, dictionary,
    encryption::{
        crypt_filters::{Aes128CryptFilter, Aes256CryptFilter, CryptFilter},
        decrypt_object, encrypt_object,
    },
};

fn document() -> Document {
    let mut doc = Document::with_version("1.7");
    let pages = doc.add_object(dictionary! { "Type" => "Pages", "Kids" => Vec::<Object>::new(), "Count" => 0 });
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", root);
    doc.trailer
        .set("ID", vec![Object::string_literal("0123456789abcdef"); 2]);
    doc
}

fn state(doc: &Document, version: u8, name: &[u8]) -> EncryptionState {
    let filter: Arc<dyn CryptFilter> = match version {
        4 => Arc::new(Aes128CryptFilter),
        5 => Arc::new(Aes256CryptFilter),
        _ => unreachable!(),
    };
    let filters = BTreeMap::from([(b"StdCF".to_vec(), filter)]);
    EncryptionState::try_from(match version {
        4 => EncryptionVersion::V4 {
            document: doc,
            encrypt_metadata: true,
            crypt_filters: filters,
            stream_filter: name.to_vec(),
            string_filter: name.to_vec(),
            owner_password: "owner",
            user_password: "",
            permissions: Permissions::all(),
        },
        5 => EncryptionVersion::V5 {
            encrypt_metadata: true,
            crypt_filters: filters,
            file_encryption_key: &[9; 32],
            stream_filter: name.to_vec(),
            string_filter: name.to_vec(),
            owner_password: "owner",
            user_password: "",
            permissions: Permissions::all(),
        },
        _ => unreachable!(),
    })
    .unwrap()
}

fn payload() -> Object {
    Stream::new(
        dictionary! { "Label" => Object::string_literal("locked.txt") },
        b"plain stream".to_vec(),
    )
    .into()
}

fn assert_plain(object: &Object) {
    let stream = object.as_stream().unwrap();
    assert_eq!(stream.content, b"plain stream");
    assert_eq!(stream.dict.get(b"Label").unwrap().as_str().unwrap(), b"locked.txt");
}

fn writing_preserves_identity(name: &[u8]) {
    for version in [4, 5] {
        let mut doc = document();
        let state = state(&doc, version, name);
        let id = doc.add_object(payload());
        doc.encrypt(&state).unwrap();
        assert_plain(doc.get_object(id).unwrap());
    }
}

#[test]
fn explicit_identity_preserves_plaintext_when_encrypting() {
    writing_preserves_identity(b"Identity");
}

#[test]
fn default_identity_preserves_plaintext_when_encrypting() {
    writing_preserves_identity(b"");
}

fn reading_preserves_identity(omit_names: bool) {
    for version in [4, 5] {
        let mut doc = document();
        let state = state(&doc, version, b"Identity");
        let id = doc.add_object(payload());
        // Build a plaintext payload under the encryption dictionary independently of encrypt().
        let mut encryption = state.encode().unwrap();
        if omit_names {
            encryption.remove(b"StmF");
            encryption.remove(b"StrF");
        }
        let encryption_id = doc.add_object(encryption);
        doc.trailer.set("Encrypt", encryption_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let loaded = Document::load_mem(&bytes).unwrap();
        assert_plain(loaded.get_object(id).unwrap());
    }
}

#[test]
fn explicit_identity_preserves_plaintext_when_loading() {
    reading_preserves_identity(false);
}

#[test]
fn omitted_filter_names_preserve_plaintext_when_loading() {
    reading_preserves_identity(true);
}

#[test]
fn named_aes_filters_still_encrypt_and_decrypt() {
    for version in [4, 5] {
        let doc = document();
        let state = state(&doc, version, b"StdCF");
        let mut object = payload();
        encrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_ne!(object.as_stream().unwrap().content, b"plain stream");
        assert_ne!(
            object
                .as_stream()
                .unwrap()
                .dict
                .get(b"Label")
                .unwrap()
                .as_str()
                .unwrap(),
            b"locked.txt"
        );
        decrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_plain(&object);
    }
}

#[test]
fn legacy_rc4_defaults_still_encrypt_and_decrypt() {
    for version in [1, 2] {
        let doc = document();
        let state = EncryptionState::try_from(match version {
            1 => EncryptionVersion::V1 {
                document: &doc,
                owner_password: "owner",
                user_password: "",
                permissions: Permissions::all(),
            },
            2 => EncryptionVersion::V2 {
                document: &doc,
                owner_password: "owner",
                user_password: "",
                key_length: 128,
                permissions: Permissions::all(),
            },
            _ => unreachable!(),
        })
        .unwrap();
        let mut object = payload();
        encrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_ne!(object.as_stream().unwrap().content, b"plain stream");
        decrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_plain(&object);
    }
}

#[test]
fn crypt_filter_stream_honors_omitted_and_array_decode_parms() {
    use lopdf::encryption::crypt_filters::Rc4CryptFilter;

    let doc = document();
    let filters = BTreeMap::from([
        (b"StdCF".to_vec(), Arc::new(Aes128CryptFilter) as Arc<dyn CryptFilter>),
        (b"AltCF".to_vec(), Arc::new(Rc4CryptFilter) as Arc<dyn CryptFilter>),
    ]);
    let state = EncryptionState::try_from(EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: true,
        crypt_filters: filters,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "",
        permissions: Permissions::all(),
    })
    .unwrap();

    // Omitted /DecodeParms and null entry in array /DecodeParms both default to Identity.
    for dict in [
        dictionary! { "Filter" => "Crypt" },
        dictionary! {
            "Filter" => vec!["Crypt".into(), "FlateDecode".into()],
            "DecodeParms" => vec![dictionary! { "Name" => "Identity" }.into(), Object::Null],
        },
        dictionary! {
            "Filter" => vec!["Crypt".into(), "FlateDecode".into()],
            "DecodeParms" => vec![Object::Null, Object::Null],
        },
        dictionary! {
            "Filter" => "Crypt",
            "DecodeParms" => dictionary! { "Name" => "Identity" },
        },
    ] {
        let mut object: Object = Stream::new(dict.clone(), b"plain stream".to_vec()).into();
        encrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_eq!(object.as_stream().unwrap().content, b"plain stream", "{dict:?}");
        decrypt_object(&state, (10, 0), &mut object).unwrap();
        assert_eq!(object.as_stream().unwrap().content, b"plain stream", "{dict:?}");
    }

    // Array /DecodeParms selects the named crypt filter at /Crypt's position in /Filter.
    let mut alt_obj: Object = Stream::new(
        dictionary! {
            "Filter" => vec!["FlateDecode".into(), "Crypt".into()],
            "DecodeParms" => vec![Object::Null, dictionary! { "Name" => "AltCF" }.into()],
        },
        b"plain stream".to_vec(),
    )
    .into();
    encrypt_object(&state, (10, 0), &mut alt_obj).unwrap();
    // RC4 preserves the 12-byte length; AES-128 would pad to 32 bytes (IV + block).
    assert_eq!(alt_obj.as_stream().unwrap().content.len(), b"plain stream".len());
    assert_ne!(alt_obj.as_stream().unwrap().content, b"plain stream");
    decrypt_object(&state, (10, 0), &mut alt_obj).unwrap();
    assert_eq!(alt_obj.as_stream().unwrap().content, b"plain stream");
}

#[test]
fn a_decrypted_stream_with_a_crypt_filter_can_be_decoded() {
    for (version, name) in [(4, "Identity"), (4, "StdCF"), (5, "Identity"), (5, "StdCF")] {
        let mut doc = document();
        let state = state(&doc, version, b"StdCF");

        let content = b"plain stream ".repeat(20);
        let mut flate = Stream::new(dictionary! {}, content.clone());
        flate.compress().unwrap();
        assert!(flate.is_compressed());
        flate.dict.set("Filter", vec!["Crypt".into(), "FlateDecode".into()]);
        flate
            .dict
            .set("DecodeParms", vec![dictionary! { "Name" => name }.into(), Object::Null]);
        let flate = doc.add_object(flate);
        let alone = doc.add_object(Stream::new(
            dictionary! { "Filter" => "Crypt", "DecodeParms" => dictionary! { "Name" => name } },
            content.clone(),
        ));

        doc.encrypt(&state).unwrap();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        // The empty user password decrypts the document as it is loaded.
        let loaded = Document::load_mem(&bytes).unwrap();

        for id in [flate, alone] {
            let stream = loaded.get_object(id).unwrap().as_stream().unwrap();
            assert_eq!(stream.decompressed_content().unwrap(), content);
            assert!(stream.decompressed_content_with_limit(content.len() - 1).is_err());
        }
    }
}
