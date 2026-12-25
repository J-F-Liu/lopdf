//! A `/Pages` node's `/Count` is the file's claim, not a measure of what the tree holds. Collecting
//! the pages reserves room for the lower bound the page iterator hints, so a claim of 2^58 pages
//! used to abort the process on that allocation. A claim that is too low must not hide pages
//! either.

use lopdf::Document;

/// A PDF of `objects`, each the body of `N 0 obj` numbered from 1 (object 1 is the catalog),
/// with a classic cross-reference table.
fn build(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn a_page_tree_claiming_more_pages_than_memory_holds_is_read() {
    // The second kid is a /Pages node with no kids that claims 2^58 pages.
    let pdf = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [] /Count 288230376151711744 >>",
    ]);
    let document = Document::load_mem(&pdf).expect("the file is syntactically valid");

    let pages = document.get_pages();

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[&1], (3, 0));
}

#[test]
fn page_counts_that_overflow_when_added_are_read() {
    // Three kids that each claim i64::MAX pages add up past usize::MAX on a 64-bit target.
    let pdf = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [] /Count 9223372036854775807 >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [] /Count 9223372036854775807 >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [] /Count 9223372036854775807 >>",
    ]);
    let document = Document::load_mem(&pdf).expect("the file is syntactically valid");

    assert_eq!(document.get_pages().len(), 1);
}

#[test]
fn a_count_that_claims_too_few_pages_does_not_cap_the_hint() {
    // The second level claims no pages and holds three, so the hint must not cap iteration.
    let pdf = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R 6 0 R] /Count 0 >>",
        "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>",
        "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>",
        "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>",
    ]);
    let document = Document::load_mem(&pdf).expect("the file is syntactically valid");

    let upper = document.page_iter().size_hint().1;
    let pages: Vec<_> = document.page_iter().collect();

    assert_eq!(pages, [(4, 0), (5, 0), (6, 0)]);
    assert!(upper.expect("the walk is bounded") >= pages.len());
}

#[test]
fn size_hint_lower_bound_is_never_inflated_by_untrusted_claims() {
    // An empty `/Pages` claiming 100 pages and a non-page dictionary yield zero items.
    let pdf = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 101 >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [] /Count 100 >>",
        "<< /Type /Font >>",
    ]);
    let document = Document::load_mem(&pdf).unwrap();

    let (lower, upper) = document.page_iter().size_hint();
    let pages: Vec<_> = document.page_iter().collect();

    assert!(pages.is_empty());
    assert_eq!(lower, 0);
    assert!(upper.is_some());
}
