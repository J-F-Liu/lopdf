#[cfg(not(feature = "async"))]
mod sync_tests {
    use lopdf::{Document, Error, LoadOptions, Object, ParseError};
    use std::fs::File;

    #[test]
    fn load_options_default() {
        let opts = LoadOptions::default();
        assert!(opts.password.is_none());
        assert!(opts.filter.is_none());
        assert!(!opts.strict);
        assert_eq!(opts.max_decompressed_size, Some(lopdf::DEFAULT_MAX_DECOMPRESSED_SIZE));
    }

    #[test]
    fn load_options_with_password() {
        let opts = LoadOptions::with_password("secret");
        assert_eq!(opts.password.as_deref(), Some("secret"));
        assert!(opts.filter.is_none());
        assert!(!opts.strict);
        assert_eq!(opts.max_decompressed_size, Some(lopdf::DEFAULT_MAX_DECOMPRESSED_SIZE));
    }

    #[test]
    fn load_options_with_filter() {
        fn my_filter(id: (u32, u16), obj: &mut Object) -> Option<((u32, u16), Object)> {
            Some((id, obj.clone()))
        }
        let opts = LoadOptions::with_filter(my_filter);
        assert!(opts.password.is_none());
        assert!(opts.filter.is_some());
        assert!(!opts.strict);
    }

    #[test]
    fn load_options_debug_masks_password() {
        let opts = LoadOptions::with_password("supersecret");
        let debug = format!("{:?}", opts);
        assert!(
            !debug.contains("supersecret"),
            "password should be masked in Debug output"
        );
        assert!(debug.contains("***"), "masked password should show ***");
    }

    #[test]
    fn load_options_debug_no_password() {
        let opts = LoadOptions::default();
        let debug = format!("{:?}", opts);
        assert!(debug.contains("None"));
    }

    #[test]
    fn load_with_options_default_matches_load() {
        let doc1 = Document::load("assets/example.pdf").unwrap();
        let doc2 = Document::load_with_options("assets/example.pdf", LoadOptions::default()).unwrap();
        assert_eq!(doc1.version, doc2.version);
        assert_eq!(doc1.objects.len(), doc2.objects.len());
    }

    #[test]
    fn load_from_with_options_default_matches_load_from() {
        let doc1 = Document::load_from(File::open("assets/example.pdf").unwrap()).unwrap();
        let doc2 = Document::load_from_with_options(File::open("assets/example.pdf").unwrap(), LoadOptions::default())
            .unwrap();
        assert_eq!(doc1.version, doc2.version);
        assert_eq!(doc1.objects.len(), doc2.objects.len());
    }

    #[test]
    fn load_mem_with_options_default_matches_load_mem() {
        let buf = std::fs::read("assets/example.pdf").unwrap();
        let doc1 = Document::load_mem(&buf).unwrap();
        let doc2 = Document::load_mem_with_options(&buf, LoadOptions::default()).unwrap();
        assert_eq!(doc1.version, doc2.version);
        assert_eq!(doc1.objects.len(), doc2.objects.len());
    }

    #[test]
    fn load_with_options_filter_removes_objects() {
        // Filter that drops all stream objects
        fn drop_streams(id: (u32, u16), obj: &mut Object) -> Option<((u32, u16), Object)> {
            if obj.as_stream().is_ok() {
                None
            } else {
                Some((id, obj.clone()))
            }
        }

        let full = Document::load("assets/example.pdf").unwrap();
        let filtered =
            Document::load_with_options("assets/example.pdf", LoadOptions::with_filter(drop_streams)).unwrap();

        let full_streams = full.objects.values().filter(|o| o.as_stream().is_ok()).count();
        let filtered_streams = filtered.objects.values().filter(|o| o.as_stream().is_ok()).count();

        assert!(full_streams > 0, "example.pdf should have streams");
        assert_eq!(filtered_streams, 0, "filter should have removed all streams");
        assert!(
            filtered.objects.len() < full.objects.len(),
            "filtered doc should have fewer objects"
        );
    }

    #[test]
    fn load_mem_with_options_filter() {
        // Filter that only keeps dictionary objects
        fn only_dicts(id: (u32, u16), obj: &mut Object) -> Option<((u32, u16), Object)> {
            if obj.as_dict().is_ok() {
                Some((id, obj.clone()))
            } else {
                None
            }
        }

        let buf = std::fs::read("assets/example.pdf").unwrap();
        let filtered = Document::load_mem_with_options(&buf, LoadOptions::with_filter(only_dicts)).unwrap();

        // All remaining objects should be dictionaries
        for obj in filtered.objects.values() {
            assert!(obj.as_dict().is_ok(), "all objects should be dictionaries after filter");
        }
    }

    /// `assets/encrypted.pdf` opens with an empty user password. Its embedded files are top-level
    /// streams and its fonts sit in object streams, so the filter has to run on both.
    #[test]
    fn load_with_options_filter_on_encrypted_pdf() {
        fn has_type(obj: &Object, name: &[u8]) -> bool {
            let dict = match obj {
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &stream.dict,
                _ => return false,
            };
            dict.has_type(name)
        }

        fn drop_fonts_and_embedded_files(id: (u32, u16), obj: &mut Object) -> Option<((u32, u16), Object)> {
            if has_type(obj, b"Font") || has_type(obj, b"EmbeddedFile") {
                None
            } else {
                Some((id, obj.clone()))
            }
        }

        let count = |doc: &Document, name: &[u8]| doc.objects.values().filter(|o| has_type(o, name)).count();

        let full = Document::load("assets/encrypted.pdf").unwrap();
        assert!(count(&full, b"Font") > 0, "encrypted.pdf should have fonts");
        assert!(
            count(&full, b"EmbeddedFile") > 0,
            "encrypted.pdf should have embedded files"
        );

        let filtered = Document::load_with_options(
            "assets/encrypted.pdf",
            LoadOptions::with_filter(drop_fonts_and_embedded_files),
        )
        .unwrap();
        assert!(filtered.encryption_state.is_some());
        assert_eq!(
            count(&filtered, b"Font"),
            0,
            "filter should drop fonts in object streams"
        );
        assert_eq!(
            count(&filtered, b"EmbeddedFile"),
            0,
            "filter should drop top-level streams"
        );
        assert_eq!(
            filtered.get_pages().len(),
            1,
            "objects the filter keeps should still load"
        );
    }

    #[test]
    fn load_with_options_strict_true_loads_valid_pdf() {
        // strict=true should still load a valid, conforming PDF
        let doc = Document::load_with_options(
            "assets/example.pdf",
            LoadOptions {
                strict: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(doc.version, "1.5");
    }

    #[test]
    fn load_with_options_password_on_encrypted_pdf() {
        let doc = Document::load_with_options("assets/encrypted.pdf", LoadOptions::with_password("")).unwrap();
        assert!(!doc.is_encrypted());
        assert!(doc.encryption_state.is_some());
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 1);
    }

    #[test]
    fn load_mem_with_options_password_on_encrypted_pdf() {
        let buf = std::fs::read("assets/encrypted.pdf").unwrap();
        let doc = Document::load_mem_with_options(&buf, LoadOptions::with_password("")).unwrap();
        assert!(!doc.is_encrypted());
        assert!(doc.encryption_state.is_some());
    }

    #[test]
    fn load_with_options_combined_password_and_strict() {
        let opts = LoadOptions {
            password: Some(String::new()),
            strict: true,
            ..Default::default()
        };
        let doc = Document::load_with_options("assets/encrypted.pdf", opts).unwrap();
        assert!(!doc.is_encrypted());
        assert!(doc.encryption_state.is_some());
    }

    #[test]
    fn load_with_options_nonexistent_file() {
        let result = Document::load_with_options("nonexistent.pdf", LoadOptions::default());
        assert!(result.is_err());
    }

    /// The header is only rejected in strict mode: a buffer with binary bytes
    /// on the header line parses its header leniently, and fails later because
    /// the rest is not a real PDF.
    #[test]
    fn strict_decides_whether_binary_bytes_on_the_header_line_are_rejected() {
        let buf = b"%PDF-1.3 \xb0\x9f\x92\x9c\r%%EOF\r";

        let strict = Document::load_mem_with_options(
            buf,
            LoadOptions {
                strict: true,
                ..Default::default()
            },
        );
        assert!(matches!(
            strict.unwrap_err(),
            Error::Parse(ParseError::InvalidFileHeader)
        ));

        if let Err(error) = Document::load_mem_with_options(buf, LoadOptions::default()) {
            assert!(
                !error.to_string().contains("invalid file header"),
                "lenient mode should accept binary bytes on header line, got: {error}"
            );
        }
    }
}
