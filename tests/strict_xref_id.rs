#![cfg(not(feature = "async"))]

use lopdf::{
    Document, EncryptionState, EncryptionVersion, Error, LoadOptions, Object, Permissions, StringFormat, dictionary,
    encryption::{
        crypt_filters::{Aes256CryptFilter, CryptFilter},
        encrypt_object,
    },
};
use std::{collections::BTreeMap, io::Write, sync::Arc};

fn build_plain_pdf(xref_num: u32, xref_gen: u16) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (num, body) in [
        (1u32, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>"),
    ] {
        offsets.push(pdf.len());
        let header_num = if num == 3 { xref_num } else { num };
        write!(pdf, "{header_num} 0 obj\n{body}\nendobj\n").unwrap();
    }
    let xref_offset = pdf.len();
    write!(pdf, "xref\n0 4\n0000000000 65535 f \n").unwrap();
    for (idx, offset) in offsets.into_iter().enumerate() {
        let generation = if idx == 2 { xref_gen } else { 0 };
        writeln!(pdf, "{offset:010} {generation:05} n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    )
    .unwrap();
    pdf
}

fn build_aes_encrypted_pdf(header_num_for_obj_4: u32, corrupt_parse: bool, corrupt_decrypt: bool) -> Vec<u8> {
    let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
        file_encryption_key: &[7u8; 32],
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "user",
        permissions: Permissions::all(),
    })
    .unwrap();

    let mut obj4 = Object::Dictionary(dictionary! { "Note" => Object::string_literal("secret") });
    if corrupt_decrypt {
        // Invalid AES ciphertext length (not a multiple of 16 bytes past the IV).
        obj4 = Object::Dictionary(dictionary! { "Note" => Object::String(vec![0xAA; 17], StringFormat::Hexadecimal) });
    } else {
        encrypt_object(&state, (4, 0), &mut obj4).unwrap();
        if let Ok(dict) = obj4.as_dict_mut()
            && let Ok(bytes) = dict.get(b"Note").and_then(Object::as_str)
        {
            let bytes = bytes.to_vec();
            dict.set(b"Note".as_slice(), Object::String(bytes, StringFormat::Hexadecimal));
        }
    }

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = [0usize; 6];
    for (num, body) in [
        (1usize, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>"),
    ] {
        offsets[num] = pdf.len();
        write!(pdf, "{num} 0 obj\n{body}\nendobj\n").unwrap();
    }
    offsets[4] = pdf.len();
    if corrupt_parse {
        write!(pdf, "{header_num_for_obj_4} 0 obj\n<< /Broken \nendobj\n").unwrap();
    } else {
        write!(pdf, "{header_num_for_obj_4} 0 obj\n{obj4:?}\nendobj\n").unwrap();
    }
    offsets[5] = pdf.len();
    let mut enc_dict = state.encode().unwrap();
    for key in [b"O".as_slice(), b"U", b"OE", b"UE", b"Perms"] {
        if let Ok(obj) = enc_dict.get(key)
            && let Ok(bytes) = obj.as_str()
        {
            enc_dict.set(key, Object::String(bytes.to_vec(), StringFormat::Hexadecimal));
        }
    }
    write!(pdf, "5 0 obj\n{enc_dict:?}\nendobj\n").unwrap();

    let xref_offset = pdf.len();
    write!(pdf, "xref\n0 6\n0000000000 65535 f \n").unwrap();
    for offset in &offsets[1..=5] {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 6 /Root 1 0 R /Encrypt 5 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    )
    .unwrap();
    pdf
}

fn load_opts(strict: bool, password: Option<&str>) -> LoadOptions {
    LoadOptions {
        strict,
        password: password.map(str::to_owned),
        ..LoadOptions::default()
    }
}

#[test]
fn strict_load_rejects_plain_xref_object_id_mismatch() {
    let pdf = build_plain_pdf(9, 0);
    assert!(matches!(
        Document::load_mem_with_options(&pdf, load_opts(true, None)),
        Err(Error::ObjectIdMismatch)
    ));
    assert!(Document::load_mem(&pdf).is_ok());
}

#[test]
fn strict_load_rejects_plain_xref_generation_mismatch() {
    let pdf = build_plain_pdf(3, 1);
    assert!(matches!(
        Document::load_mem_with_options(&pdf, load_opts(true, None)),
        Err(Error::ObjectIdMismatch)
    ));
    assert!(Document::load_mem(&pdf).is_ok());
}

#[test]
fn strict_load_rejects_encrypted_xref_object_id_mismatch() {
    let pdf = build_aes_encrypted_pdf(9, false, false);
    assert!(matches!(
        Document::load_mem_with_options(&pdf, load_opts(true, Some("user"))),
        Err(Error::ObjectIdMismatch)
    ));
    assert!(Document::load_mem_with_options(&pdf, load_opts(false, Some("user"))).is_ok());
}

#[test]
fn strict_load_propagates_encrypted_object_parse_error() {
    let pdf = build_aes_encrypted_pdf(4, true, false);
    assert!(Document::load_mem_with_options(&pdf, load_opts(true, Some("user"))).is_err());
    assert!(Document::load_mem_with_options(&pdf, load_opts(false, Some("user"))).is_ok());
}

#[test]
fn strict_load_propagates_encrypted_object_decryption_error() {
    let pdf = build_aes_encrypted_pdf(4, false, true);
    assert!(matches!(
        Document::load_mem_with_options(&pdf, load_opts(true, Some("user"))),
        Err(Error::Decryption(_))
    ));
    assert!(Document::load_mem_with_options(&pdf, load_opts(false, Some("user"))).is_ok());
}
