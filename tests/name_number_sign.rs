use lopdf::Document;

/// A one-page PDF 1.1 file, in which `#` has no special meaning in a name, with a font named `/F#1`.
fn pdf_with_number_sign_in_font_name() -> Vec<u8> {
    let content = "BT /F#1 24 Tf 20 20 Td (Hello) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R /Resources << /Font << /F#1 4 0 R >> >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];

    let mut pdf = b"%PDF-1.1\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes());
    pdf
}

#[test]
fn a_number_sign_in_a_name_does_not_lose_the_object() {
    let mut doc = Document::load_mem(&pdf_with_number_sign_in_font_name()).unwrap();
    assert_eq!(doc.get_pages().len(), 1);
    assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Hello");

    // Saved, the `#` is written as `#23`, which reads back as the same name.
    let mut saved = Vec::new();
    doc.save_to(&mut saved).unwrap();
    let saved = Document::load_mem(&saved).unwrap();
    assert_eq!(saved.extract_text(&[1]).unwrap().trim(), "Hello");
}
