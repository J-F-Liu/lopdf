//! References that each need the next one read before the first can be: a stream whose indirect
//! `/Length` is another stream's, whose own `/Length` is indirect, and so on, or an object that
//! is listed as held in an object stream that is itself listed as held in another. Every hop is
//! a call inside the one before, so a long chain used to overflow the stack and abort the
//! process instead of ending the read.

use lopdf::Document;

/// A PDF of `objects`, each the body of `N 0 obj` numbered from 1 (object 1 is the catalog),
/// with a classic cross-reference table.
#[cfg(not(target_arch = "wasm32"))]
fn build(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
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

/// A file of `plain` objects at their numbers and `packed` objects listed as held in an object
/// stream (number, container), followed by one cross-reference stream numbered past both. When
/// `info` is set the trailer's `/Info` refers to that object.
fn xref_stream_file(plain: &[(u32, Vec<u8>)], packed: &[(u32, u32)], info: Option<u32>) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut entries = std::collections::BTreeMap::new();
    for (number, body) in plain {
        entries.insert(*number, (1u8, u32::try_from(file.len()).unwrap()));
        file.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        file.extend_from_slice(body);
        file.extend_from_slice(b"\nendobj\n");
    }
    for (number, container) in packed {
        entries.insert(*number, (2, *container));
    }
    let own = entries.keys().max().map_or(1, |last| last + 1);
    let at = file.len();
    entries.insert(own, (1, u32::try_from(at).unwrap()));
    let mut data = Vec::new();
    for number in 0..=own {
        let (kind, field) = entries.get(&number).copied().unwrap_or((0, 0));
        data.push(kind);
        data.extend_from_slice(&field.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
    }
    let info = info.map(|number| format!(" /Info {number} 0 R")).unwrap_or_default();
    file.extend_from_slice(
        format!(
            "{own} 0 obj\n<< /Type /XRef /Size {} /W [1 4 2] /Root 1 0 R{info} /Length {} >>\nstream\n",
            own + 1,
            data.len()
        )
        .as_bytes(),
    );
    file.extend_from_slice(&data);
    file.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
    file
}

/// Catalog, page tree and page: objects 1 to 3 of every test document.
fn page_objects() -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>".to_vec(),
    ]
}

/// A document with a chain of `hops` streams, objects 4 and up, each one's `/Length` the next
/// one's reference and the last one's `0`. Reading the first stream resolves its length through
/// every stream after it.
#[cfg(not(target_arch = "wasm32"))]
fn length_chain(hops: u32) -> Vec<u8> {
    let mut objects = page_objects();
    for hop in 0..hops {
        let length = if hop + 1 == hops {
            "0".to_owned()
        } else {
            format!("{} 0 R", hop + 5)
        };
        objects.push(format!("<< /Length {length} >>\nstream\n\nendstream").into_bytes());
    }
    build(&objects)
}

/// A document whose stream 4 has the `/Length` object 5, which the table lists as held in
/// object stream 6, which it lists as held in 7, and so on `depth` times. A held object's
/// container is found before a byte of it is read, so each container is one call deeper.
#[cfg(not(target_arch = "wasm32"))]
fn container_chain(depth: u32) -> Vec<u8> {
    let mut plain: Vec<(u32, Vec<u8>)> = page_objects()
        .into_iter()
        .zip(1..)
        .map(|(body, number)| (number, body))
        .collect();
    plain.push((4, b"<< /Length 5 0 R >>\nstream\n\nendstream".to_vec()));
    let packed: Vec<(u32, u32)> = (5..5 + depth).map(|number| (number, number + 1)).collect();
    xref_stream_file(&plain, &packed, None)
}

/// A document where each of `depth` objects is resolved inside the one before it. Object 5 is
/// an integer held in object stream 6, whose own `/Length` is object 7, held in object stream
/// 8, and so on. An odd `depth` ends with an integer that is not held in a container, an even
/// one with an object stream whose `/Length` is direct.
///
/// With `title` unset, stream 4 holds `hello` and has the `/Length` object 5, so the chain is
/// what its content waits on. With `title` set, object 5 is instead a dictionary with the
/// title `hi`, the trailer's `/Info` refers to it, and stream 4 has a direct length, so the
/// chain is what a reader of the title waits on.
fn resolving_chain(depth: u32, title: bool) -> Vec<u8> {
    let mut plain: Vec<(u32, Vec<u8>)> = page_objects()
        .into_iter()
        .zip(1..)
        .map(|(body, number)| (number, body))
        .collect();
    let stream = if title {
        b"<< /Length 5 >>\nstream\nhello\nendstream".to_vec()
    } else {
        b"<< /Length 5 0 R >>\nstream\nhello\nendstream".to_vec()
    };
    plain.push((4, stream));
    let mut packed = Vec::new();
    // What the next integer must say: the length of the stream that asked for it.
    let mut length = "hello".len();
    for hop in 1..=depth {
        let number = 4 + hop;
        if hop % 2 == 1 {
            if hop == depth {
                plain.push((number, format!("{length}").into_bytes()));
            } else {
                packed.push((number, number + 1));
            }
        } else {
            let held = number - 1;
            let value = if title && held == 5 {
                "<< /Title (hi) >>".to_owned()
            } else {
                length.to_string()
            };
            let content = format!("{held} 0 {value} ");
            let first = format!("{held} 0 ").len();
            let next_length = if hop == depth {
                content.len().to_string()
            } else {
                format!("{} 0 R", number + 1)
            };
            plain.push((
                number,
                format!("<< /Type /ObjStm /N 1 /First {first} /Length {next_length} >>\nstream\n{content}\nendstream")
                    .into_bytes(),
            ));
            length = content.len();
        }
    }
    xref_stream_file(&plain, &packed, title.then_some(5))
}

/// Loads `bytes` on a thread with a 2 MiB stack, the size a rayon worker gets. A stack
/// overflow aborts the whole test binary.
#[cfg(not(target_arch = "wasm32"))]
fn load_on_a_small_stack(bytes: Vec<u8>) -> lopdf::Result<Document> {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || Document::load_mem(&bytes))
        .unwrap()
        .join()
        .unwrap()
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_long_chain_of_stream_lengths_ends_the_read() {
    // The advisory's shape, longer than any stack holds: each stream's length is the next one's.
    let document = load_on_a_small_stack(length_chain(10_000)).expect("the rest of the document is intact");
    assert_eq!(document.get_pages().len(), 1);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_long_chain_of_object_stream_containers_ends_the_read() {
    let document = load_on_a_small_stack(container_chain(10_000)).expect("the rest of the document is intact");
    assert_eq!(document.get_pages().len(), 1);
}

/// The title of a file whose trailer's `/Info` is the head of a chain of `hops` objects. The
/// title is read on the calling thread, one object inside the one before it.
fn title_after(hops: u32) -> Option<String> {
    Document::load_metadata_mem(&resolving_chain(hops, true))
        .expect("the file itself is intact")
        .title
}

#[test]
fn a_chain_at_the_depth_limit_resolves() {
    assert_eq!(title_after(16).as_deref(), Some("hi"));
}

#[test]
fn a_chain_past_the_depth_limit_is_refused() {
    assert_eq!(title_after(17), None);
}

#[test]
fn a_chain_past_the_depth_limit_still_loads_in_full() {
    // A refusal is not an error, and at this depth it must not cost the objects held in the
    // chain's containers or the content of the stream that waits on it, however the load is
    // scheduled. A longer chain loses what is held past the limit, and which objects depends on
    // the order a load reaches them.
    let document = Document::load_mem(&resolving_chain(17, false)).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    let stream = document.get_object((4, 0)).unwrap().as_stream().unwrap();
    assert_eq!(stream.content, b"hello");
    assert_eq!(document.objects.len(), 4 + 17 + 1);
}
