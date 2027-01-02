use lopdf::{Document, Object};

#[test]
fn keyless_nested_dictionary_pairs_are_hoisted() {
    let objects = [
        (1, "<< /Type /Catalog /Pages 2 0 R /Extra 3 0 R >>"),
        (2, "<< /Type /Pages /Kids [] /Count 0 >>"),
        (3, "<< <</O /Table /Scope /Both>> >>"),
    ];
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());

    let doc = Document::load_mem(&pdf).unwrap();
    let dict = doc.get_dictionary((3, 0)).unwrap();
    assert_eq!(dict.get(b"O").unwrap(), &Object::from("Table"));
    assert_eq!(dict.get(b"Scope").unwrap(), &Object::from("Both"));
}
