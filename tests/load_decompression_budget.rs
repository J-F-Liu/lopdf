#![cfg(not(feature = "async"))]

use lopdf::{DecompressError, DecompressionBudget, Document, Error, LoadOptions, Object, dictionary};

#[test]
fn decoded_streams_share_the_load_budget() {
    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let page = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
    });
    document.set_object(
        pages,
        dictionary! {
            "Type" => "Pages", "Count" => 1, "Kids" => vec![Object::Reference(page)],
        },
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    let info = document.add_object(dictionary! { "Title" => Object::string_literal("Budget test") });
    document.trailer.set("Root", catalog);
    document.trailer.set("Info", info);
    let mut bytes = Vec::new();
    document.save_modern(&mut bytes).unwrap();

    let parsed = Document::load_mem(&bytes).unwrap();
    let sizes: Vec<_> = parsed
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter(|stream| stream.dict.has_type(b"ObjStm") || stream.dict.has_type(b"XRef"))
        .map(|stream| stream.get_plain_content().unwrap().len())
        .collect();
    let total: usize = sizes.iter().sum();
    let largest = *sizes.iter().max().unwrap();
    assert!(total > largest);

    for (strict, force_reconstruct) in [(false, false), (true, false), (false, true)] {
        let options = LoadOptions {
            strict,
            force_reconstruct,
            max_decompressed_size: Some(largest),
            ..LoadOptions::default()
        };
        Document::load_mem_with_options(&bytes, options.clone()).unwrap();
        let limited = LoadOptions {
            decompression_budget: Some(DecompressionBudget::new(largest)),
            ..options.clone()
        };
        assert!(matches!(
            Document::load_mem_with_options(&bytes, limited),
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) if limit == largest
        ));
        let shared = LoadOptions {
            decompression_budget: Some(DecompressionBudget::new(total)),
            ..options
        };
        Document::load_mem_with_options(&bytes, shared.clone()).unwrap();
        assert!(matches!(
            Document::load_mem_with_options(&bytes, shared),
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) if limit == total
        ));
    }
}
