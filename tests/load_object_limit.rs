#![cfg(not(feature = "async"))]

mod utils;

use flate2::{Compression, write::ZlibEncoder};
use lopdf::{
    DecompressionBudget, Document, EncryptionState, EncryptionVersion, Error, LoadOptions, Object, Permissions, Reader,
    Stream, StringFormat, dictionary, encryption::encrypt_object,
};
use std::collections::HashSet;
use std::io::Write;

/// A one-page PDF whose object 4 is an object stream holding `decoded` (with `/First` at
/// `first`), and whose cross-reference stream lists object 5 as its member.
fn object_stream_pdf(decoded: &str, first: usize, encrypted: bool) -> Vec<u8> {
    let mut document = Document::with_version("1.5");
    document.trailer.set(
        "ID",
        vec![
            Object::string_literal("0123456789abcdef"),
            Object::string_literal("fedcba9876543210"),
        ],
    );
    let state = encrypted.then(|| {
        EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password: "owner",
            user_password: "user",
            key_length: 128,
            permissions: Permissions::all(),
        })
        .unwrap()
    });
    let mut compressor = ZlibEncoder::new(Vec::new(), Compression::default());
    compressor.write_all(decoded.as_bytes()).unwrap();
    let mut container = Object::Stream(Stream::new(
        dictionary! { "Type" => "ObjStm", "N" => 1, "First" => first as i64, "Filter" => "FlateDecode" },
        compressor.finish().unwrap(),
    ));
    if let Some(state) = &state {
        encrypt_object(state, (4, 0), &mut container).unwrap();
    }
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = [0usize; 8];
    for (number, body) in [
        (1, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>"),
    ] {
        offsets[number] = pdf.len();
        write!(pdf, "{number} 0 obj\n{body}\nendobj\n").unwrap();
    }
    offsets[4] = pdf.len();
    let stream = container.as_stream().unwrap();
    write!(pdf, "4 0 obj\n{:?}\nstream\n", stream.dict).unwrap();
    pdf.extend_from_slice(&stream.content);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    if let Some(state) = &state {
        offsets[7] = pdf.len();
        let mut encryption_dictionary = state.encode().unwrap();
        for key in [b"O", b"U"] {
            let bytes = encryption_dictionary.get(key).unwrap().as_str().unwrap().to_vec();
            encryption_dictionary.set(key, Object::String(bytes, StringFormat::Hexadecimal));
        }
        write!(pdf, "7 0 obj\n{encryption_dictionary:?}\nendobj\n").unwrap();
    }
    offsets[6] = pdf.len();
    let size = if encrypted { 8 } else { 7 };
    let mut xref = Vec::new();
    for (number, offset) in offsets.iter().enumerate().take(size) {
        let (kind, field, generation): (u8, u32, u16) = match number {
            0 => (0, 0, 65535),
            5 => (2, 4, 0),
            _ => (1, *offset as u32, 0),
        };
        xref.push(kind);
        xref.extend_from_slice(&field.to_be_bytes());
        xref.extend_from_slice(&generation.to_be_bytes());
    }
    let mut trailer = dictionary! {
        "Type" => "XRef", "Size" => size as i64, "W" => vec![1.into(), 4.into(), 2.into()],
        "Root" => Object::Reference((1, 0)), "Length" => xref.len() as i64,
    };
    if encrypted {
        trailer.set("Encrypt", Object::Reference((7, 0)));
        trailer.set("ID", document.trailer.get(b"ID").unwrap().clone());
    }
    write!(pdf, "6 0 obj\n{trailer:?}\nstream\n").unwrap();
    pdf.extend_from_slice(&xref);
    write!(pdf, "\nendstream\nendobj\nstartxref\n{}\n%%EOF\n", offsets[6]).unwrap();
    pdf
}

const INTEGERS: usize = 200_000;
const LIMIT: usize = 10_000;

/// One member, object 5: an array of [`INTEGERS`] zeros. It decodes to about 400 KB, so it is
/// the single-stream case that no byte limit catches, at a size a test can load.
fn integers_member() -> (String, usize) {
    let header = "5 0 ";
    (format!("{header}[{}]", "0 ".repeat(INTEGERS)), header.len())
}

fn options(encrypted: bool, strict: bool) -> LoadOptions {
    LoadOptions {
        password: encrypted.then(|| "user".to_owned()),
        strict,
        ..LoadOptions::default()
    }
}

#[test]
fn byte_limits_do_not_bound_the_objects_in_one_stream() {
    let (decoded, first) = integers_member();
    for encrypted in [false, true] {
        let bytes = object_stream_pdf(&decoded, first, encrypted);
        // Both byte limits from earlier fixes let the stream through: each stream is within
        // the per-stream size, and the whole load is within the shared budget.
        let document = Document::load_mem_with_options(
            &bytes,
            LoadOptions {
                max_decompressed_size: Some(decoded.len()),
                decompression_budget: Some(DecompressionBudget::new(2 * decoded.len())),
                ..options(encrypted, false)
            },
        )
        .unwrap();
        assert_eq!(document.get_object((5, 0)).unwrap().as_array().unwrap().len(), INTEGERS);
    }
}

#[test]
fn object_limit_stops_one_stream_of_integers() {
    let (decoded, first) = integers_member();
    for encrypted in [false, true] {
        let bytes = object_stream_pdf(&decoded, first, encrypted);
        for strict in [false, true] {
            let result = Document::load_mem_with_options(
                &bytes,
                LoadOptions {
                    max_objects: Some(LIMIT),
                    ..options(encrypted, strict)
                },
            );
            assert!(
                matches!(result, Err(Error::ObjectLimitExceeded { limit: LIMIT })),
                "encrypted={encrypted}, strict={strict}: got {:?}",
                result.map(|document| document.objects.len())
            );
        }
    }
}

#[test]
fn object_limit_stops_an_index_that_names_many_members() {
    // The numbers before `/First` name the members. 100,000 pairs name more members than
    // the limit allows, whatever the body holds.
    let header = "5 0 ".repeat(100_000);
    let decoded = format!("{header}null");
    for encrypted in [false, true] {
        let bytes = object_stream_pdf(&decoded, header.len(), encrypted);
        let result = Document::load_mem_with_options(
            &bytes,
            LoadOptions {
                max_objects: Some(LIMIT),
                ..options(encrypted, false)
            },
        );
        assert!(
            matches!(result, Err(Error::ObjectLimitExceeded { limit: LIMIT })),
            "encrypted={encrypted}: got {:?}",
            result.map(|document| document.objects.len())
        );
    }
}

#[test]
fn object_limit_counts_objects_outside_object_streams() {
    let mut document = Document::with_version("1.5");
    let pages = document.new_object_id();
    let page = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages });
    document.set_object(
        pages,
        dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![Object::Reference(page)] },
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    document.add_object(vec![Object::Integer(0); 50_000]);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    assert!(Document::load_mem(&bytes).is_ok());
    for strict in [false, true] {
        let result = Document::load_mem_with_options(
            &bytes,
            LoadOptions {
                max_objects: Some(LIMIT),
                ..options(false, strict)
            },
        );
        assert!(
            matches!(result, Err(Error::ObjectLimitExceeded { limit: LIMIT })),
            "strict={strict}: got {:?}",
            result.map(|document| document.objects.len())
        );
    }
}

#[test]
fn object_limit_leaves_an_ordinary_document_alone() {
    let decoded = "5 0 << /Value (small) >>";
    for encrypted in [false, true] {
        let bytes = object_stream_pdf(decoded, 4, encrypted);
        for strict in [false, true] {
            let document = Document::load_mem_with_options(
                &bytes,
                LoadOptions {
                    max_objects: Some(1_000),
                    ..options(encrypted, strict)
                },
            )
            .unwrap();
            assert_eq!(
                document
                    .get_dictionary((5, 0))
                    .unwrap()
                    .get(b"Value")
                    .unwrap()
                    .as_str()
                    .unwrap(),
                b"small"
            );
            assert_eq!(document.get_pages().len(), 1);

            // The same document holds more than a handful of objects.
            let result = Document::load_mem_with_options(
                &bytes,
                LoadOptions {
                    max_objects: Some(3),
                    ..options(encrypted, strict)
                },
            );
            assert!(
                matches!(result, Err(Error::ObjectLimitExceeded { limit: 3 })),
                "encrypted={encrypted}, strict={strict}"
            );
        }
    }
}

#[test]
fn object_limit_applies_to_objects_read_one_at_a_time() {
    let (decoded, first) = integers_member();
    let bytes = object_stream_pdf(&decoded, first, false);
    let reader = Reader::open(&bytes, LoadOptions::with_max_objects(LIMIT)).unwrap();
    // The page tree is small and reads fine.
    assert!(reader.get_object((1, 0), &mut HashSet::new()).is_ok());
    assert!(matches!(
        reader.get_object((5, 0), &mut HashSet::new()),
        Err(Error::ObjectLimitExceeded { limit: LIMIT })
    ));
}

fn classic_pdf_with_trailer(bodies: &[Vec<u8>], extra_trailer: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj", index + 1).unwrap();
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size {} /Root 1 0 R {extra_trailer} >>\nstartxref\n{xref}\n%%EOF\n",
        bodies.len() + 1
    )
    .unwrap();
    pdf
}

#[test]
fn object_limit_counts_trailer_dictionary_values_and_arrays() {
    let extra = format!("/Extra [{}]", vec!["0"; 50_000].join(" "));
    let bytes = classic_pdf_with_trailer(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
        ],
        &extra,
    );

    for force_reconstruct in [false, true] {
        for strict in [false, true] {
            let result = Document::load_mem_with_options(
                &bytes,
                LoadOptions {
                    max_objects: Some(LIMIT),
                    force_reconstruct,
                    strict,
                    ..LoadOptions::default()
                },
            );
            assert!(
                matches!(result, Err(Error::ObjectLimitExceeded { limit: LIMIT })),
                "force_reconstruct={force_reconstruct}, strict={strict}: got {:?}",
                result.map(|doc| doc.trailer.get(b"Extra").ok().cloned())
            );
        }
    }

    // The same load without a limit is valid.
    assert!(Document::load_mem(&bytes).is_ok());
}

#[test]
fn max_objects_is_shared_with_reconstruction_fallback() {
    // Unreadable /Pages triggers reconstruction; both passes share one object allowance.
    let limit = 60usize;
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 999 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
    ];
    for number in 0..40 {
        bodies.push(format!("{number}").into_bytes());
    }
    let bytes = classic_pdf_with_trailer(&bodies, "");

    // One pass alone fits below the limit...
    assert!(
        Document::load_mem_with_options(
            &bytes,
            LoadOptions {
                max_objects: Some(1_000),
                force_reconstruct: true,
                ..LoadOptions::default()
            },
        )
        .is_ok()
    );

    // ...but both passes together must not exceed it.
    let result = Document::load_mem_with_options(
        &bytes,
        LoadOptions {
            max_objects: Some(limit),
            ..LoadOptions::default()
        },
    );
    assert!(
        matches!(result, Err(Error::ObjectLimitExceeded { limit: 60 })),
        "got {:?}",
        result.map(|doc| doc.objects.len())
    );
}

#[test]
fn reconstruction_fallback_propagates_object_limit_refusals() {
    // Pass 1 skips free object 50; reconstruction parses its 40-pair index, whose pre-check
    // refusal must surface as ObjectLimitExceeded even through lenient fallback.
    let index = "20 0 ".repeat(40);
    let content = format!("{index}0");
    let body50 = format!(
        "<< /Type /ObjStm /N 40 /First {} /Length {} >>\nstream\n{content}\nendstream",
        index.len(),
        content.len()
    )
    .into_bytes();

    let pdf = utils::numbered_pdf(
        &[(1, b"<< /Type /Catalog /Pages 999 0 R >>".to_vec()), (50, body50)],
        &[50],
    );

    for limit in [25usize, 40] {
        // Direct reconstruction hits the same refusal and reports it...
        let forced = Document::load_mem_with_options(
            &pdf,
            LoadOptions {
                max_objects: Some(limit),
                force_reconstruct: true,
                ..LoadOptions::default()
            },
        );
        assert!(matches!(forced, Err(Error::ObjectLimitExceeded { limit: l }) if l == limit));

        // Automatic fallback must propagate the refusal too.
        let result = Document::load_mem_with_options(
            &pdf,
            LoadOptions {
                max_objects: Some(limit),
                ..LoadOptions::default()
            },
        );
        assert!(
            matches!(result, Err(Error::ObjectLimitExceeded { limit: l }) if l == limit),
            "limit={limit}: got {:?}",
            result.map(|doc| doc.objects.len())
        );
    }

    assert!(Document::load_mem(&pdf).is_ok());
}
