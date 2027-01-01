use std::collections::HashSet;

use indexmap::IndexMap;

use super::{Destination, Dictionary, Document, Error, Object, ObjectId, Result};

#[derive(Debug, Clone)]
pub enum Outline {
    Destination(Destination),
    SubOutlines(Vec<Outline>),
}

impl Document {
    pub fn get_outline(
        &self, node: &Dictionary, named_destinations: &mut IndexMap<Vec<u8>, Destination>,
    ) -> Result<Option<Outline>> {
        let action = match self.get_dict_in_dict(node, b"A") {
            Ok(a) => a,
            Err(_) => {
                return self.build_outline_result(
                    node.get(b"Dest")?,
                    node.get_deref(b"Title", self)?,
                    named_destinations,
                );
            }
        };
        let command = action.get(b"S")?.as_name()?;
        if command != b"GoTo" && command != b"GoToR" {
            return Err(Error::InvalidOutline("Expected GoTo or GoToR".to_string()));
        }
        self.build_outline_result(action.get(b"D")?, node.get_deref(b"Title", self)?, named_destinations)
    }

    pub fn get_outlines(
        &self, node: Option<Object>, outlines: Option<Vec<Outline>>,
        named_destinations: &mut IndexMap<Vec<u8>, Destination>,
    ) -> Result<Option<Vec<Outline>>> {
        self.get_outlines_impl(node, outlines, named_destinations, 0)
    }

    fn get_outlines_impl(
        &self, mut node: Option<Object>, mut outlines: Option<Vec<Outline>>,
        named_destinations: &mut IndexMap<Vec<u8>, Destination>, depth: usize,
    ) -> Result<Option<Vec<Outline>>> {
        if depth >= crate::reader::MAX_NESTING_DEPTH {
            return Err(Error::RecursionLimit);
        }
        if outlines.is_none() {
            let catalog = self.catalog()?;
            let mut dict_node = match self.get_dict_in_dict(catalog, b"Outlines") {
                Ok(dict_node) => dict_node,
                Err(Error::DictKey(_)) => return Ok(None),
                Err(err) => return Err(err),
            };
            outlines = Some(Vec::new());
            let first = self.get_dict_in_dict(dict_node, b"First");
            if let Ok(first) = first {
                dict_node = first;
            }
            // Destinations can be named in the PDF 1.1 /Dests dictionary of the catalog, with
            // names as keys, and in the /Dests name tree of the /Names dictionary.
            if let Ok(dests) = self.get_dict_in_dict(catalog, b"Dests") {
                self.get_dests_dictionary(dests, named_destinations);
            }
            if let Ok(tree) = self
                .get_dict_in_dict(catalog, b"Names")
                .and_then(|names| self.get_dict_in_dict(names, b"Dests"))
            {
                self.get_named_destinations(tree, named_destinations)?;
            }
            node = Some(Object::Dictionary(dict_node.clone()));
        }
        if node.is_none() {
            return Ok(outlines);
        }
        let node = node.unwrap();
        let mut node = match node.as_dict() {
            Ok(n) => n,
            Err(_) => self.get_object(node.as_reference()?)?.as_dict()?,
        };

        let mut visited = HashSet::<*const Dictionary>::new();
        visited.insert(node);
        loop {
            if let Ok(Some(outline)) = self.get_outline(node, named_destinations)
                && let Some(ref mut outlines) = outlines
            {
                outlines.push(outline);
            }

            // A /First that doesn't lead to a dictionary is skipped like a /Next is.
            if let Ok(first) = self.get_dict_in_dict(node, b"First") {
                let sub_outlines = Vec::new();
                let sub_outlines = self.get_outlines_impl(
                    Some(Object::Dictionary(first.clone())),
                    Some(sub_outlines),
                    named_destinations,
                    depth + 1,
                )?;
                if let Some(sub_outlines) = sub_outlines
                    && !sub_outlines.is_empty()
                    && let Some(ref mut outlines) = outlines
                {
                    outlines.push(Outline::SubOutlines(sub_outlines));
                }
            }

            node = match self.get_dict_in_dict(node, b"Next") {
                Ok(n) => n,
                Err(_) => break,
            };
            if !visited.insert(node) {
                return Err(Error::ReferenceLimit);
            }
        }
        Ok(outlines)
    }

    pub fn delete_outlines(&mut self) -> Result<()> {
        if let Some(outlines_id) = self
            .catalog()?
            .get(b"Outlines")
            .ok()
            .and_then(|v| v.as_reference().ok())
        {
            let outlines = self.get_dictionary(outlines_id)?;
            let mut ids = Vec::new();
            if let Ok(Object::Reference(first)) = outlines.get(b"First") {
                self.collect_outlines(*first, 0, &mut HashSet::new(), &mut ids)?;
            }
            ids.push(outlines_id);
            self.delete_objects_in_turn(&ids);
        }

        Ok(())
    }

    fn build_outline_result(
        &self, dest: &Object, title: &Object, named_destinations: &mut IndexMap<Vec<u8>, Destination>,
    ) -> Result<Option<Outline>> {
        let outline = match dest {
            Object::Array(obj_array) => match obj_array.as_slice() {
                [page, typ, ..] => Outline::Destination(Destination::new(title.to_owned(), page.clone(), typ.clone())),
                _ => return Err(Error::InvalidOutline(format!("Destination array too short: {dest:?}"))),
            },
            Object::Name(key) | Object::String(key, _) => {
                if let Some(destination) = named_destinations.get_mut(key) {
                    destination.set(b"Title", title.to_owned());
                    Outline::Destination(destination.clone())
                } else {
                    return Ok(None);
                }
            }
            Object::Reference(object_id) => {
                return self.build_outline_result(self.get_object(*object_id)?, title, named_destinations);
            }
            _ => return Err(Error::InvalidOutline(format!("Unexpected destination {dest:?}"))),
        };
        Ok(Some(outline))
    }

    /// Add the outline item, its descendants and the items after it to `ids`, children first.
    fn collect_outlines(
        &self, outline: ObjectId, depth: usize, visited: &mut HashSet<ObjectId>, ids: &mut Vec<ObjectId>,
    ) -> Result<()> {
        if depth >= crate::reader::MAX_NESTING_DEPTH {
            return Err(Error::RecursionLimit);
        }
        let mut cur = Some(outline);

        while let Some(id) = cur.take() {
            // A /First or /Next that doesn't lead to a dictionary ends the list, like in get_outlines.
            // So does one that leads to an item found before.
            let Ok(outline) = self.get_dictionary(id) else {
                break;
            };
            if !visited.insert(id) {
                break;
            }

            if let Ok(first) = outline.get(b"First").and_then(Object::as_reference) {
                self.collect_outlines(first, depth + 1, visited, ids)?;
            }
            cur = outline.get(b"Next").and_then(Object::as_reference).ok();
            ids.push(id);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Document, Error, Object};

    #[test]
    fn delete_outlines_with_missing_items() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id });
        let pages = dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 };
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        // A /First and a /Next to objects that aren't there, as when the object stream holding
        // them can't be read.
        let missing_first = doc.new_object_id();
        let missing_next = doc.new_object_id();
        let outlines_id = doc.new_object_id();
        let child = doc.add_object(dictionary! {
            "Title" => Object::string_literal("Child"),
            "Dest" => vec![page_id.into(), "Fit".into()],
            "Next" => missing_next,
        });
        let second = doc.add_object(dictionary! {
            "Title" => Object::string_literal("Second"),
            "Parent" => outlines_id,
            "Dest" => vec![page_id.into(), "Fit".into()],
            "First" => child,
        });
        let first = doc.add_object(dictionary! {
            "Title" => Object::string_literal("First"),
            "Parent" => outlines_id,
            "Dest" => vec![page_id.into(), "Fit".into()],
            "First" => missing_first,
            "Next" => second,
        });
        let outlines = dictionary! { "Type" => "Outlines", "First" => first, "Last" => second };
        doc.objects.insert(outlines_id, Object::Dictionary(outlines));
        let catalog_id =
            doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id, "Outlines" => outlines_id });
        doc.trailer.set("Root", catalog_id);

        doc.delete_outlines().unwrap();

        for id in [outlines_id, first, second, child] {
            assert!(!doc.objects.contains_key(&id));
        }
        assert!(!doc.catalog().unwrap().has(b"Outlines"));
    }

    #[test]
    fn test_reference_cycle_outlines() {
        let build_pdf_with_reference_cycle_outlines = |objects: &[(u32, &[u8])]| -> Vec<u8> {
            let mut out = b"%PDF-1.5\n".to_vec();
            let mut offsets = Vec::new();
            for &(id, body) in objects {
                offsets.push((id, out.len()));
                out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
                out.extend_from_slice(body);
                out.extend_from_slice(b"\nendobj\n");
            }
            let xref_start = out.len();
            let max_id = objects.iter().map(|(id, _)| *id).max().unwrap_or(0);
            out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", max_id + 1).as_bytes());
            for id in 1..=max_id {
                if let Some((_, off)) = offsets.iter().find(|(oid, _)| *oid == id) {
                    out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
                } else {
                    out.extend_from_slice(b"0000000000 65535 f \n");
                }
            }
            out.extend_from_slice(
                format!(
                    "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
                    max_id + 1
                )
                .as_bytes(),
            );
            out
        };

        let pdf = build_pdf_with_reference_cycle_outlines(&[
            (1, b"<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>"),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, b"<< /Type /Page /Parent 2 0 R >>"),
            (4, b"<< /First 5 0 R >>"),
            (5, b"<< /Title (Loop) /Next 5 0 R >>"),
        ]);

        let doc = Document::load_mem(&pdf).unwrap();
        assert!(matches!(doc.get_toc().err(), Some(Error::ReferenceLimit)));
    }

    #[test]
    fn delete_outlines_with_cycles() {
        let mut doc = Document::with_version("1.7");
        let outlines_id = doc.new_object_id();
        let first = doc.new_object_id();
        let child = doc.new_object_id();
        let second = doc.new_object_id();
        for (id, first_id, next) in [(first, child, second), (child, first, child), (second, second, first)] {
            let item = dictionary! { "Parent" => outlines_id, "First" => first_id, "Next" => next };
            doc.objects.insert(id, Object::Dictionary(item));
        }
        let outlines = dictionary! { "Type" => "Outlines", "First" => first, "Last" => second };
        doc.objects.insert(outlines_id, Object::Dictionary(outlines));
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Outlines" => outlines_id });
        doc.trailer.set("Root", catalog_id);

        doc.delete_outlines().unwrap();

        assert_eq!(doc.objects.keys().copied().collect::<Vec<_>>(), [catalog_id]);
        assert!(!doc.catalog().unwrap().has(b"Outlines"));
    }
}
