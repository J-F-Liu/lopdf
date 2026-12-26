use lopdf::xref::XrefRecovery;
use lopdf::{Document, IncrementalDocument, LoadOptions, Object, SaveOptions, dictionary};

/// Append objects, returning each one's `(number, physical offset)`.
fn append_objects(pdf: &mut Vec<u8>, bodies: &[(u32, u16, String)]) -> Vec<(u32, usize)> {
    let mut offsets = Vec::new();
    for (number, generation, body) in bodies {
        offsets.push((*number, pdf.len()));
        pdf.extend_from_slice(format!("{number} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    offsets
}

/// Append a cross-reference table and trailer whose `startxref` records
/// `startxref_value` (tests pass broken values to force the fallback).
fn append_xref_trailer(pdf: &mut Vec<u8>, offsets: &[(u32, usize)], trailer: &str, startxref_value: usize) {
    pdf.extend_from_slice(b"xref\n");
    pdf.extend_from_slice(format!("0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for (_, offset) in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n{trailer}\nstartxref\n{startxref_value}\n%%EOF\n").as_bytes());
}

/// One-page document whose content stream embeds object-like decoy tokens
/// (`99 88 objx`, `1 2 objects`) that must never become markers.
fn sample_bodies() -> Vec<(u32, u16, String)> {
    let contents = b"BT /F1 12 Tf 20 100 Td (Hello World) Tj (99 88 objx) Tj (1 2 objects) Tj ET";
    vec![
        (1, 0, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            0,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        ),
        (
            4,
            0,
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                contents.len(),
                std::str::from_utf8(contents).unwrap()
            ),
        ),
    ]
}

fn new_pdf() -> Vec<u8> {
    b"%PDF-1.4\n".to_vec()
}

#[test]
fn startxref_past_eof_is_reconstructed_from_object_markers() {
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.trailer.get(b"Root").is_ok());
    assert_eq!(document.xref_recovery, Some(XrefRecovery::Reconstructed));

    assert!(document.get_object((99, 0)).is_err());

    let metadata = Document::load_metadata_mem(&pdf).unwrap();
    assert_eq!(metadata.page_count, 1);
    assert_eq!(metadata.xref_recovery, Some(XrefRecovery::Reconstructed));
}

#[test]
fn strict_mode_does_not_reconstruct() {
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);
    let strict = LoadOptions {
        strict: true,
        ..Default::default()
    };

    assert!(Document::load_mem_with_options(&pdf, strict).is_err());
}

#[test]
fn startxref_pointing_into_a_stream_falls_back_to_reconstruction() {
    // Pointer lands mid-payload, beyond the correction window.
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    let payload = pdf.windows(7).position(|window| window == b"stream\n").unwrap() + 7;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", payload + 30);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    let Object::Stream(stream) = document.get_object((4, 0)).unwrap() else {
        panic!("reconstructed object must remain a stream");
    };
    assert!(stream.content.starts_with(b"BT"));
}

#[test]
fn reconstruction_prefers_newer_revisions_of_duplicated_objects() {
    // A second revision redefines object 2; its startxref is corrupted.
    let mut pdf = new_pdf();
    let mut offsets = append_objects(&mut pdf, &sample_bodies());
    let first_startxref = pdf.len();
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", first_startxref);

    let revised_pages = "<< /Type /Pages /Kids [3 0 R] /Count 42 >>";
    let revision_offset = pdf.len();
    pdf.extend_from_slice(format!("2 0 obj\n{revised_pages}\nendobj\n").as_bytes());
    offsets.retain(|(number, _)| *number != 2);
    offsets.push((2, revision_offset));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    let count = document
        .get_object((2, 0))
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Count")
        .unwrap()
        .as_i64()
        .unwrap();
    assert_eq!(count, 42);
    assert_eq!(document.get_pages().len(), 1);
}

#[test]
fn saving_a_reconstructed_document_writes_no_stale_prev() {
    // The newest trailer chains to the first revision's table with /Prev, an
    // offset into the damaged file that a save must not copy into the new one.
    let mut pdf = new_pdf();
    let mut offsets = append_objects(&mut pdf, &sample_bodies());
    let first_xref = pdf.len();
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", first_xref);

    let revision_offset = pdf.len();
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    offsets.retain(|(number, _)| *number != 2);
    offsets.push((2, revision_offset));
    let broken_startxref = pdf.len() + 4096;
    let trailer = format!("<< /Size 5 /Root 1 0 R /Prev {first_xref} >>");
    append_xref_trailer(&mut pdf, &offsets, &trailer, broken_startxref);

    let mut document = Document::load_mem(&pdf).unwrap();
    assert!(!document.trailer.has(b"Prev"));
    // Nor does an incremental update copy it: there is no table to chain to.
    assert!(!Document::new_from_prev(&document).trailer.has(b"Prev"));

    let mut saved = Vec::new();
    document.save_to(&mut saved).unwrap();
    let strict = LoadOptions {
        strict: true,
        ..Default::default()
    };
    let reloaded = Document::load_mem_with_options(&saved, strict).unwrap();
    assert_eq!(reloaded.get_pages().len(), 1);
}

#[test]
fn reconstruction_skips_trailers_whose_root_was_not_found() {
    // A trailing bogus trailer references absent catalog object 77.
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);
    pdf.extend_from_slice(b"trailer\n<< /Size 12 /Root 77 0 R >>\n%%EOF\n");

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((77, 0)).is_err());
}

#[test]
fn reconstruction_fails_when_no_trailer_has_a_usable_root() {
    // Nor can a catalog stand in for the trailer: its `/Pages` names an object the file lacks.
    let mut bodies = sample_bodies();
    bodies[0].2 = "<< /Type /Catalog /Pages 9 0 R >>".to_string();
    let mut pdf = new_pdf();
    append_objects(&mut pdf, &bodies);
    pdf.extend_from_slice(b"trailer\n<< /Size 5 >>\n");
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &[], "", broken_startxref);

    assert!(Document::load_mem(&pdf).is_err());
}

/// A one-page document whose uncompressed content stream embeds whole
/// object-header lines that must never be scanned as markers.
fn sample_bodies_with_decoy_stream() -> Vec<(u32, u16, String)> {
    let contents = b"(1 0 obj)\nBT ET\n5 0 obj";
    let mut bodies = sample_bodies();
    bodies[3] = (
        4,
        0,
        format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            contents.len(),
            std::str::from_utf8(contents).unwrap()
        ),
    );
    bodies
}

#[test]
fn reconstruction_ignores_object_headers_inside_streams() {
    // The decoys sit at line starts inside the payload; the `(1 0 obj)` one
    // must not overwrite the genuine catalog entry for object 1.
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies_with_decoy_stream());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 6 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((1, 0)).unwrap().as_dict().unwrap().has(b"Type"));
    assert!(document.get_object((5, 0)).is_err());
}

#[test]
fn reconstruction_rejects_absurd_object_numbers() {
    // A comment forging a huge object header would inflate size/max_id via
    // Xref::insert and eventually overflow new_object_id().
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    pdf.extend_from_slice(b"%4294967290 0 obj\n");
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let mut document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.max_id, 4);
    assert_eq!(document.new_object_id(), (5, 0));
}

#[test]
fn reconstructed_size_counts_object_numbers_not_physical_copies() {
    // Two revisions of every object: 8 markers, but the highest number is 4.
    let mut pdf = new_pdf();
    let mut offsets = append_objects(&mut pdf, &sample_bodies());
    offsets.extend(append_objects(&mut pdf, &sample_bodies()));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 9 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.max_id, 4);
    assert_eq!(document.reference_table.size, 5);
    assert_eq!(document.get_pages().len(), 1);
}

/// Append an `/ObjStm` container holding `members` (object number + body).
fn append_objstm(pdf: &mut Vec<u8>, number: u32, members: &[(u32, &[u8])]) {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    let mut index = String::new();
    let mut body: Vec<u8> = Vec::new();
    for (id, data) in members {
        index.push_str(&format!("{id} {}\n", body.len()));
        body.extend_from_slice(data);
    }
    let first = index.len();
    let content = [index.as_bytes(), body.as_slice()].concat();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&content).unwrap();
    let compressed = encoder.finish().unwrap();

    pdf.extend_from_slice(
        format!(
            "{number} 0 obj\n<< /Type /ObjStm /N {} /First {first} /Length {} /Filter /FlateDecode >>\nstream\n",
            members.len(),
            compressed.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&compressed);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
}

#[test]
fn reconstructed_max_id_covers_object_stream_members() {
    // Objects 5-7 live inside the ObjStm container 2; only objects 1 and 2
    // are scanned as markers, so max_id must still reach 7 after loading.
    let mut pdf = new_pdf();
    let pages = b"<< /Type /Pages /Kids [6 0 R] /Count 1 >>";
    let page = b"<< /Type /Page /Parent 5 0 R /MediaBox [0 0 200 200] >>";
    let info = b"<< /Type /Info /Producer (x) >>";
    let mut offsets = append_objects(&mut pdf, &[(1, 0, "<< /Type /Catalog /Pages 5 0 R >>".to_string())]);
    let objstm_offset = pdf.len();
    append_objstm(&mut pdf, 2, &[(5, pages), (6, page), (7, info)]);
    offsets.push((2, objstm_offset));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 8 /Root 1 0 R >>", broken_startxref);

    let mut document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((7, 0)).is_ok());
    assert_eq!(document.max_id, 7);
    assert_eq!(document.new_object_id(), (8, 0));
}

/// Catalog, pages, and page bodies without the content stream object.
fn page_tree_bodies() -> Vec<(u32, u16, String)> {
    vec![
        (1, 0, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            0,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        ),
    ]
}

#[test]
fn reconstruction_recovers_objects_after_a_stream_without_endstream() {
    // The damaged stream cannot bound its payload; objects written after it
    // must still be scanned instead of dropping the whole fallback.
    let mut pdf = new_pdf();
    pdf.extend_from_slice(b"4 0 obj\n<< /Length 5 >>\nstream\nBT ET\nendstrXXm\nendobj\n");
    let offsets = append_objects(&mut pdf, &page_tree_bodies());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((1, 0)).is_ok());
}

#[test]
fn reconstruction_bounds_unterminated_stream_by_its_length_hint() {
    // Without `endstream` the payload is unbounded; honouring the direct
    // /Length keeps its line-start decoy from shadowing the catalog.
    let mut pdf = new_pdf();
    let mut offsets = append_objects(&mut pdf, &page_tree_bodies());
    let payload = b"1 0 obj\n<< /Bogus true >>\nendobj\n";
    let fourth_offset = pdf.len();
    pdf.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", payload.len()).as_bytes());
    pdf.extend_from_slice(payload);
    pdf.extend_from_slice(b"endstrXXm\nendobj\n");
    offsets.push((4, fourth_offset));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((1, 0)).unwrap().as_dict().unwrap().has(b"Type"));
}

#[test]
fn reconstruction_does_not_use_a_previous_objects_length_hint() {
    // Object 4's damaged stream carries no /Length; the stale `/Length 300`
    // from object 5's dictionary must not skip past objects 1-3.
    let mut pdf = new_pdf();
    let fifth_offset = pdf.len();
    pdf.extend_from_slice(b"5 0 obj\n<< /Length 300 >>\nstream\nBT ET\nendstream\nendobj\n");
    let fourth_offset = pdf.len();
    pdf.extend_from_slice(b"4 0 obj\n<< /Type /XObject >>\nstream\nPAYLOAD\nendstrXXm\nendobj\n");
    let mut offsets = append_objects(&mut pdf, &page_tree_bodies());
    offsets.push((4, fourth_offset));
    offsets.push((5, fifth_offset));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 6 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((1, 0)).unwrap().as_dict().unwrap().has(b"Type"));
}

#[test]
fn reconstruction_takes_a_length_hint_only_from_the_streams_own_dictionary() {
    // A `stream` line without a header of its own follows object 4's
    // unterminated payload. Object 4's /Length must not bound that keyword's
    // payload as well, or the scan skips the catalog header after it.
    let mut pdf = new_pdf();
    let fourth_offset = pdf.len();
    pdf.extend_from_slice(b"4 0 obj\n<< /Length 7 >>\nstream\nPAYLOAD\nendstrXXm\nstream\n");
    let mut offsets = append_objects(&mut pdf, &page_tree_bodies());
    offsets.push((4, fourth_offset));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.get_object((1, 0)).unwrap().as_dict().unwrap().has(b"Type"));
}

#[test]
fn reconstruction_scan_stays_linear_after_many_unterminated_streams() {
    // No `endstream` follows any of these keywords. Searching the rest of the
    // file for one at every keyword, and back to the last `obj` for a /Length
    // hint, made the scan quadratic: about 2 s for these 128 KiB in release.
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    pdf.extend_from_slice(&b"stream\n".repeat(128 * 1024 / 7));
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
}

#[test]
fn reconstruction_accepts_indented_object_headers() {
    // Real generators indent object headers; blanks between the line start
    // and the digits must not hide the marker.
    let mut pdf = new_pdf();
    let first_offset = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    let second_offset = pdf.len();
    pdf.extend_from_slice(b" 2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    let third_offset = pdf.len();
    pdf.extend_from_slice(b"\t3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n");
    let offsets = vec![(1, first_offset), (2, second_offset), (3, third_offset)];
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 4 /Root 1 0 R >>", broken_startxref);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert_eq!(document.max_id, 3);
}

#[test]
fn incremental_update_omits_prev_without_a_real_xref_location() {
    // Reconstructed document: no on-disk xref exists, so no /Prev may point
    // at end-of-file.
    let mut pdf = new_pdf();
    let offsets = append_objects(&mut pdf, &sample_bodies());
    let broken_startxref = pdf.len() + 4096;
    append_xref_trailer(&mut pdf, &offsets, "<< /Size 5 /Root 1 0 R >>", broken_startxref);
    let document = Document::load_mem(&pdf).unwrap();

    let update = Document::new_from_prev(&document);
    assert!(update.trailer.get(b"Prev").is_err());

    // Contrast: a normally loaded document keeps its /Prev chain intact.
    let mut valid = new_pdf();
    let valid_offsets = append_objects(&mut valid, &sample_bodies());
    let xref_pos = valid.len();
    append_xref_trailer(&mut valid, &valid_offsets, "<< /Size 5 /Root 1 0 R >>", xref_pos);
    let valid_document = Document::load_mem(&valid).unwrap();
    assert_eq!(valid_document.xref_recovery, None);
    assert_eq!(Document::load_metadata_mem(&valid).unwrap().xref_recovery, None);

    let valid_update = Document::new_from_prev(&valid_document);
    assert_eq!(
        valid_update.trailer.get(b"Prev").unwrap().as_i64().unwrap(),
        xref_pos as i64
    );
}

/// Without a cross-reference section that `/Prev` could name, the section of the update lists the
/// objects of the file too. The rebuilt table of the first file does not list objects 60 and 61,
/// which are in an object stream, because the trailer names no cross-reference stream.
#[test]
fn incremental_update_of_a_rebuilt_file_lists_every_object() {
    let mut bodies = sample_bodies();
    let members = "60 0 61 17 << /Lang (en) >>\n<< /Lang (de) >>";
    let dictionary = format!("<< /Type /ObjStm /N 2 /First 11 /Length {} >>", members.len());
    bodies.push((5, 0, format!("{dictionary}\nstream\n{members}\nendstream")));
    let mut with_table = new_pdf();
    let offsets = append_objects(&mut with_table, &bodies);
    let broken_startxref = with_table.len() + 4096;
    append_xref_trailer(
        &mut with_table,
        &offsets,
        "<< /Size 62 /Root 1 0 R >>",
        broken_startxref,
    );
    let mut with_streams = xref_stream_file(true);
    break_startxref(&mut with_streams);

    for (pdf, unlisted) in [(with_table, vec![(60, 0), (61, 0)]), (with_streams, vec![])] {
        let rebuilt = Document::load_mem(&pdf).unwrap();
        assert_eq!(rebuilt.xref_recovery, Some(XrefRecovery::Reconstructed));
        let is_unlisted = |id: &(u32, u16)| rebuilt.reference_table.get(id.0).is_none();
        assert_eq!(
            rebuilt.objects.keys().copied().filter(is_unlisted).collect::<Vec<_>>(),
            unlisted
        );

        let mut update = IncrementalDocument::create_from(pdf.clone(), rebuilt.clone());
        for id in rebuilt.get_pages().into_values().chain(unlisted.last().copied()) {
            update.opt_clone_object_to_new_document(id).unwrap();
            let object = update.new_document.get_object_mut(id).unwrap();
            object.as_dict_mut().unwrap().set("Changed", true);
        }
        let mut saved = Vec::new();
        update.save_to(&mut saved).unwrap();
        assert!(saved.starts_with(&pdf));

        let strict = LoadOptions {
            strict: true,
            ..Default::default()
        };
        let document = Document::load_mem_with_options(&saved, strict).unwrap();
        assert_eq!(document.get_pages(), rebuilt.get_pages());
        for (&id, object) in &rebuilt.objects {
            let object = update.new_document.get_object(id).unwrap_or(object);
            assert_eq!(document.get_object(id).unwrap(), object);
            assert!(document.reference_table.get(id.0).is_some(), "{id:?} is not listed");
        }
    }
}

/// `example.pdf` written with a cross-reference stream, so without a `trailer`
/// keyword, and with its catalog and page tree in object streams if asked.
fn xref_stream_file(use_object_streams: bool) -> Vec<u8> {
    let mut document = Document::load_mem(include_bytes!("../assets/example.pdf")).unwrap();
    let options = SaveOptions {
        use_object_streams,
        use_xref_streams: true,
        ..Default::default()
    };
    let mut pdf = Vec::new();
    document.save_with_options(&mut pdf, options).unwrap();
    assert!(!pdf.windows(7).any(|window| window == b"trailer"));
    pdf
}

/// Point the last `startxref` past the end of the file.
fn break_startxref(pdf: &mut Vec<u8>) {
    let keyword = pdf.windows(9).rposition(|window| window == b"startxref").unwrap();
    pdf.truncate(keyword);
    let broken_startxref = pdf.len() + 4096;
    pdf.extend_from_slice(format!("startxref\n{broken_startxref}\n%%EOF\n").as_bytes());
}

#[test]
fn reconstruction_uses_the_dictionary_of_a_cross_reference_stream_as_trailer() {
    let mut pdf = xref_stream_file(false);
    break_startxref(&mut pdf);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(document.trailer.get(b"Root").is_ok());
    assert_eq!(Document::load_metadata_mem(&pdf).unwrap().page_count, 1);

    let strict = LoadOptions {
        strict: true,
        ..Default::default()
    };
    assert!(Document::load_mem_with_options(&pdf, strict).is_err());
}

#[test]
fn reconstruction_finds_compressed_objects_through_cross_reference_streams() {
    // The catalog and page tree live in an object stream and have no header
    // of their own: only the cross-reference stream says where they are.
    let mut pdf = xref_stream_file(true);
    break_startxref(&mut pdf);

    let document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert_eq!(Document::load_metadata_mem(&pdf).unwrap().page_count, 1);
}

#[test]
fn reconstruction_takes_the_trailer_of_the_newest_cross_reference_stream() {
    // An incremental update adds an Info dictionary. Its cross-reference
    // stream lists only the new objects and chains to the first one with
    // /Prev, so the catalog is found through the older stream.
    let base = xref_stream_file(true);
    let mut update: IncrementalDocument = base.as_slice().try_into().unwrap();
    let info = update
        .new_document
        .add_object(dictionary! { "Title" => Object::string_literal("Revised") });
    update.new_document.trailer.set("Info", info);
    let mut pdf = Vec::new();
    update.save_to(&mut pdf).unwrap();
    break_startxref(&mut pdf);

    let mut document = Document::load_mem(&pdf).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    assert!(!document.trailer.has(b"Prev"));
    let metadata = Document::load_metadata_mem(&pdf).unwrap();
    assert_eq!(metadata.title.as_deref(), Some("Revised"));
    assert_eq!(metadata.page_count, 1);

    // The trailer chain is gone, so a save writes a file that loads as is.
    let mut saved = Vec::new();
    document.save_to(&mut saved).unwrap();
    let strict = LoadOptions {
        strict: true,
        ..Default::default()
    };
    assert_eq!(
        Document::load_mem_with_options(&saved, strict)
            .unwrap()
            .get_pages()
            .len(),
        1
    );
}
