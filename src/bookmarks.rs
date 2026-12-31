use super::{Dictionary, Document, Error, Object, ObjectId};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Bookmark {
    /// Children, Must be a Collection that allows for insertion of the same page ID.
    pub children: Vec<u32>,
    pub title: String,
    /// 0, 1 for italic, 2 for bold, 3 for italic bold
    pub format: u32,
    /// R,G,B
    pub color: [f32; 3],
    pub page: ObjectId,
    pub id: u32,
}

impl Bookmark {
    pub fn new(title: String, color: [f32; 3], format: u32, page: ObjectId) -> Bookmark {
        Bookmark {
            children: Vec::new(),
            title,
            format,
            color,
            page,
            id: 0,
        }
    }
}

impl Document {
    pub fn add_bookmark(&mut self, mut bookmark: Bookmark, parent: Option<u32>) -> u32 {
        self.max_bookmark_id += 1;
        let id = self.max_bookmark_id;

        bookmark.id = id;

        if let Some(p) = parent {
            if let Some(b) = self.bookmark_table.get_mut(&p) {
                b.children.push(id);
            }
        } else {
            self.bookmarks.push(id);
        }

        self.bookmark_table.insert(id, bookmark);
        id
    }

    fn outline_child(
        &self, maxid: &mut u32, parent: (ObjectId, &[u32]), processed: &mut HashMap<ObjectId, Dictionary>,
    ) -> (Option<ObjectId>, Option<ObjectId>, i64) {
        let mut first: Option<ObjectId> = None;
        let mut last: Option<ObjectId> = None;
        let mut count = 0;
        for i in parent.1 {
            // `Bookmark::children` is public, so it can name a bookmark that was never added.
            let Some(bookmark) = self.bookmark_table.get(i) else {
                continue;
            };
            count += 1;

            let mut child = Dictionary::new();
            let id: ObjectId = (next_object_number(maxid), 0);
            let info_id: ObjectId = (next_object_number(maxid), 0);

            let info = dictionary! {
                "D" =>  vec![bookmark.page.into(), Object::Name("Fit".into())],
                "S" => "GoTo",
            };

            let title_bytes = if bookmark.title.is_ascii() {
                bookmark.title.as_bytes().to_vec()
            } else {
                // If the title contains non-ASCII characters:
                // Create a new vector with the UTF-16 Byte Order Mark (BOM) for UTF-16BE.
                let mut bom = vec![0xFE, 0xFF];
                let utf16_title = bookmark.title.encode_utf16();
                // Append the UTF-16BE encoded bytes of the title to the BOM.
                bom.extend(utf16_title.flat_map(u16::to_be_bytes));
                bom
            };

            child.set("Parent", parent.0);
            child.set("Title", Object::string_literal(title_bytes));
            child.set("A", info_id);
            child.set("F", Object::Integer(bookmark.format.into()));
            child.set(
                "C",
                vec![
                    bookmark.color[0].into(),
                    bookmark.color[1].into(),
                    bookmark.color[2].into(),
                ],
            );

            if first.is_none() {
                first = Some(id);
            } else if let Some(x) = last {
                let inner_object = processed.get_mut(&x).unwrap();
                inner_object.set("Next", id);
                child.set("Prev", x);
            }

            last = Some(id);

            if !bookmark.children.is_empty() {
                let (c_first, c_last, c_count) = self.outline_child(maxid, (id, &bookmark.children[..]), processed);

                if let Some(n) = c_first {
                    child.set("First", n);
                }

                if let Some(n) = c_last {
                    child.set("Last", n);
                }

                if c_count > 0 {
                    child.set("Count", c_count);
                    count += c_count;
                }
            }

            processed.insert(id, child);
            processed.insert(info_id, info);
        }

        (first, last, count)
    }

    /// # Panics
    ///
    /// Panics if the outline needs object IDs past `u32::MAX`, as [`Document::new_object_id`]
    /// does.
    pub fn build_outline(&mut self) -> Option<ObjectId> {
        let mut processed: HashMap<ObjectId, Dictionary> = HashMap::new();

        if !self.bookmarks.is_empty() {
            let mut outline = Dictionary::new();
            let mut maxid = self.max_id;
            let id: ObjectId = (next_object_number(&mut maxid), 0);

            let (first, last, count) = self.outline_child(&mut maxid, (id, &self.bookmarks[..]), &mut processed);

            if let Some(n) = first {
                outline.set("First", n);
            }

            if let Some(n) = last {
                outline.set("Last", n);
            }

            if count > 0 {
                outline.set("Count", Object::Integer(count));
            }

            for (obj_id, obj) in processed.drain() {
                self.objects.insert(obj_id, obj.into());
            }

            self.objects.insert(id, outline.into());
            self.max_id = maxid;
            return Some(id);
        }

        None
    }
}

/// Advance `maxid` to the next object number, panicking as [`Document::new_object_id`] does
/// rather than wrapping past `u32::MAX`.
fn next_object_number(maxid: &mut u32) -> u32 {
    *maxid = maxid
        .checked_add(1)
        .unwrap_or_else(|| panic!("{}", Error::ObjectIdOverflow));
    *maxid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_outline_counts_all_open_descendants() {
        let mut doc = Document::with_version("1.7");
        let page_id = doc.new_object_id();

        let part1 = doc.add_bookmark(Bookmark::new("Part 1".into(), [0.0; 3], 0, page_id), None);
        let chapter1 = doc.add_bookmark(Bookmark::new("Chapter 1".into(), [0.0; 3], 0, page_id), Some(part1));
        doc.add_bookmark(
            Bookmark::new("Section 1.1".into(), [0.0; 3], 0, page_id),
            Some(chapter1),
        );
        doc.add_bookmark(
            Bookmark::new("Section 1.2".into(), [0.0; 3], 0, page_id),
            Some(chapter1),
        );
        doc.add_bookmark(Bookmark::new("Part 2".into(), [0.0; 3], 0, page_id), None);

        let outline_id = doc.build_outline().unwrap();
        let outline = doc.get_dictionary(outline_id).unwrap();
        assert_eq!(outline.get(b"Count").unwrap().as_i64().unwrap(), 5);

        let part1_id = outline.get(b"First").unwrap().as_reference().unwrap();
        let part1_dict = doc.get_dictionary(part1_id).unwrap();
        assert_eq!(part1_dict.get(b"Count").unwrap().as_i64().unwrap(), 3);

        let chapter1_id = part1_dict.get(b"First").unwrap().as_reference().unwrap();
        let chapter1_dict = doc.get_dictionary(chapter1_id).unwrap();
        assert_eq!(chapter1_dict.get(b"Count").unwrap().as_i64().unwrap(), 2);

        let section1_id = chapter1_dict.get(b"First").unwrap().as_reference().unwrap();
        assert!(!doc.get_dictionary(section1_id).unwrap().has(b"Count"));

        let part2_id = outline.get(b"Last").unwrap().as_reference().unwrap();
        assert!(!doc.get_dictionary(part2_id).unwrap().has(b"Count"));
    }

    #[test]
    fn build_outline_omits_count_when_children_are_missing() {
        let mut doc = Document::with_version("1.7");
        let page_id = doc.new_object_id();

        let mut bookmark = Bookmark::new("Orphan Parent".into(), [0.0; 3], 0, page_id);
        bookmark.children.push(999);
        doc.add_bookmark(bookmark, None);

        let outline_id = doc.build_outline().unwrap();
        let outline = doc.get_dictionary(outline_id).unwrap();
        assert_eq!(outline.get(b"Count").unwrap().as_i64().unwrap(), 1);

        let item_id = outline.get(b"First").unwrap().as_reference().unwrap();
        let item = doc.get_dictionary(item_id).unwrap();
        assert!(!item.has(b"First"));
        assert!(!item.has(b"Last"));
        assert!(!item.has(b"Count"));
    }
}
