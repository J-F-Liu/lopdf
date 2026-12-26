use log::warn;

use crate::{
    DEFAULT_MAX_DECOMPRESSED_SIZE, DecompressError, Error, Result,
    content::{Content, Operation},
    document::Document,
    encodings::Encoding,
    error::ParseError,
    object::Object::Name,
    xref::{Xref, XrefEntry, XrefType},
};
use crate::{Dictionary, Object, ObjectId, Stream, parser};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
    rc::Rc,
};

/// The deepest chain of form XObjects that `extract_text` follows.
const MAX_FORM_DEPTH: usize = 32;

/// The resource dictionaries of a content stream, nearest first, and the encodings of
/// their fonts.
struct TextScope<'a> {
    resources: Vec<&'a Dictionary>,
    encodings: BTreeMap<Vec<u8>, Encoding<'a>>,
}

/// A form XObject, decoded once for a page however often the page draws it.
struct TextForm<'a> {
    content: Content<Vec<Operation>>,
    size: usize,
    /// `None` for a form without `/Resources`, which uses those of the stream that draws it.
    scope: Option<TextScope<'a>>,
}

/// What `extract_text` carries from a page into the forms that it draws.
struct TextState<'a> {
    text: String,
    chunks: Vec<Result<String>>,
    /// The limit on the decompressed content of the page, and what is left of it.
    limit: Option<usize>,
    budget: Option<usize>,
    /// `None` for a form that has no text to extract.
    forms: HashMap<ObjectId, Option<Rc<TextForm<'a>>>>,
    open_forms: Vec<ObjectId>,
}

impl TextState<'_> {
    /// Count `size` bytes of content against the limit of the page.
    fn charge(&mut self, size: usize) -> Result<()> {
        if let Some(budget) = self.budget {
            self.budget = Some(budget.checked_sub(size).ok_or_else(|| self.limit_error())?);
        }
        Ok(())
    }

    fn limit_error(&self) -> Error {
        DecompressError::MemoryLimitExceeded {
            limit: self.limit.unwrap_or(0),
        }
        .into()
    }
}

impl Content<Vec<Operation>> {
    /// Decode content operations.
    pub fn decode(data: &[u8]) -> Result<Self> {
        parser::content(data).ok_or(ParseError::InvalidContentStream.into())
    }

    /// Decode content operations one at a time without collecting them.
    ///
    /// Yields the operations [`Content::decode`] returns, or its error at the point
    /// where the decode fails.
    pub fn decode_iter(data: &[u8]) -> parser::ContentOperations<'_> {
        parser::ContentOperations::new(data)
    }

    /// Strict decode content operations.
    pub fn decode_strict(data: &[u8]) -> Result<Self> {
        parser::content_strict(data).map_err(|e| e.into())
    }
}

impl Stream {
    /// Decode content after decoding all stream filters.
    pub fn decode_content(&self) -> Result<Content<Vec<Operation>>> {
        Content::decode(&self.content)
    }
}

impl Document {
    /// Get decoded page content;
    pub fn get_and_decode_page_content(&self, page_id: ObjectId) -> Result<Content<Vec<Operation>>> {
        let content_data = self.get_page_content(page_id);
        Content::decode(&content_data)
    }

    /// Add content to a page. All existing content will be unchanged.
    pub fn add_to_page_content(&mut self, page_id: ObjectId, content: Content<Vec<Operation>>) -> Result<()> {
        let content_data = Content::encode(&content)?;
        self.add_page_contents(page_id, content_data)?;
        Ok(())
    }

    /// Extract text from the given pages.
    ///
    /// The decompressed content of each page is bounded by
    /// [`DEFAULT_MAX_DECOMPRESSED_SIZE`](crate::DEFAULT_MAX_DECOMPRESSED_SIZE); a page
    /// over it fails with
    /// [`DecompressError::MemoryLimitExceeded`](crate::DecompressError::MemoryLimitExceeded).
    /// Use [`Document::extract_text_with_limit`] to choose a different bound.
    pub fn extract_text(&self, page_numbers: &[u32]) -> Result<String> {
        self.extract_text_inner(page_numbers, Some(DEFAULT_MAX_DECOMPRESSED_SIZE))
    }

    /// Extract text from the given pages, bounding the total decompressed content
    /// of each page to `max_decompressed_size` bytes.
    ///
    /// Page content is decoded via [`Document::get_page_content_with_limit`], so a
    /// small compressed content stream cannot inflate without limit. Returns
    /// [`DecompressError::MemoryLimitExceeded`](crate::DecompressError::MemoryLimitExceeded)
    /// if any requested page's content would exceed the limit.
    pub fn extract_text_with_limit(&self, page_numbers: &[u32], max_decompressed_size: usize) -> Result<String> {
        self.extract_text_inner(page_numbers, Some(max_decompressed_size))
    }

    fn extract_text_inner(&self, page_numbers: &[u32], limit: Option<usize>) -> Result<String> {
        let text_fragments = self.extract_text_chunks_inner(page_numbers, limit);
        let mut text = String::new();
        for maybe_text_fragment in text_fragments.into_iter() {
            let text_fragment = maybe_text_fragment?;
            text.push_str(&text_fragment);
        }

        Ok(text)
    }

    /// Extract text from the given pages as separate chunks.
    ///
    /// The decompressed content of each page is bounded by
    /// [`DEFAULT_MAX_DECOMPRESSED_SIZE`](crate::DEFAULT_MAX_DECOMPRESSED_SIZE); a page
    /// over it yields an `Err` chunk. Use [`Document::extract_text_chunks_with_limit`]
    /// to choose a different bound.
    pub fn extract_text_chunks(&self, page_numbers: &[u32]) -> Vec<Result<String>> {
        self.extract_text_chunks_inner(page_numbers, Some(DEFAULT_MAX_DECOMPRESSED_SIZE))
    }

    /// Counterpart to [`Document::extract_text_chunks`] with a caller-chosen bound on the
    /// total decompressed content of each page to `max_decompressed_size` bytes.
    /// A page whose content exceeds the limit yields an `Err` chunk carrying
    /// [`DecompressError::MemoryLimitExceeded`](crate::DecompressError::MemoryLimitExceeded).
    pub fn extract_text_chunks_with_limit(
        &self, page_numbers: &[u32], max_decompressed_size: usize,
    ) -> Vec<Result<String>> {
        self.extract_text_chunks_inner(page_numbers, Some(max_decompressed_size))
    }

    fn extract_text_chunks_inner(&self, page_numbers: &[u32], limit: Option<usize>) -> Vec<Result<String>> {
        let pages: BTreeMap<u32, (u32, u16)> = self.get_pages();
        page_numbers
            .iter()
            .flat_map(|page_number| {
                let result = self.extract_text_chunks_from_page(&pages, *page_number, limit);
                match result {
                    Ok(text_chunks) => text_chunks,
                    Err(err) => vec![Err(err)],
                }
            })
            .collect()
    }

    fn extract_text_chunks_from_page(
        &self, pages: &BTreeMap<u32, (u32, u16)>, page_number: u32, limit: Option<usize>,
    ) -> Result<Vec<Result<String>>> {
        let mut collected_chunks_and_errs: Vec<std::result::Result<String, Error>> = Vec::new();

        let page_id = *pages.get(&page_number).ok_or(Error::PageNumberNotFound(page_number))?;
        let fonts = self.get_page_fonts(page_id)?;
        let encodings: BTreeMap<Vec<u8>, Encoding> = fonts
            .into_iter()
            .filter_map(|(name, font)| {
                let encoding = match limit {
                    Some(max) => font.get_font_encoding_with_limit(self, max),
                    None => font.get_font_encoding(self),
                };
                match encoding {
                    Ok(it) => Some((name, it)),
                    Err(err) => {
                        collected_chunks_and_errs.push(Err(err));
                        None
                    }
                }
            })
            .collect();
        let content_data = match limit {
            Some(max) => self.get_page_content_with_limit(page_id, max)?,
            None => self.get_page_content(page_id),
        };
        let content = Content::decode(&content_data)?;

        let (resources, resource_ids) = self.get_page_resources(page_id)?;
        let inherited = resource_ids.into_iter().filter_map(|id| self.get_dictionary(id).ok());
        let scope = TextScope {
            resources: resources.into_iter().chain(inherited).collect(),
            encodings,
        };
        let mut state = TextState {
            text: String::new(),
            chunks: collected_chunks_and_errs,
            limit,
            budget: limit.map(|max| max.saturating_sub(content_data.len())),
            forms: HashMap::new(),
            open_forms: Vec::new(),
        };
        self.extract_content_text(&content.operations, &scope, None, TextLine::default(), &mut state)?;
        if !state.text.is_empty() {
            state.chunks.push(Ok(state.text));
        }

        Ok(state.chunks)
    }

    /// Extract the text of one content stream, that of a page or of a form XObject.
    fn extract_content_text<'a, 's>(
        &'a self, operations: &[Operation], scope: &'s TextScope<'a>, mut current_encoding: Option<&'s Encoding<'a>>,
        mut line: TextLine, state: &mut TextState<'a>,
    ) -> Result<()> {
        // the text after each `Tf` is extracted as a separate chunk
        let mut saved_states = Vec::new();
        for operation in operations {
            match operation.operator.as_ref() {
                // PDF 32000-1 §8.4.2 and §9.3.1: the font, its size and the leading are part of
                // the graphics state that `q` saves and `Q` restores.
                "q" => saved_states.push((current_encoding, line.font_size, line.leading)),
                "Q" => {
                    if let Some(saved_state) = saved_states.pop() {
                        (current_encoding, line.font_size, line.leading) = saved_state;
                    }
                }
                "BT" => {
                    line.matrix = IDENTITY;
                    line.start_line();
                }
                "TL" => {
                    if let Some([leading]) = operands_as_floats(&operation.operands) {
                        line.leading = leading;
                    }
                }
                // PDF 32000-1 §9.4.2: `Td` and `TD` move to the start of a line offset from the
                // current one, and `Tm` sets the line's matrix. A move off the line's baseline by
                // at least half the font height is a new line; a smaller one is a raised or
                // lowered run, such as a superscript or a subscript.
                "Td" | "TD" => {
                    if let Some([tx, ty]) = operands_as_floats(&operation.operands) {
                        if operation.operator == "TD" {
                            line.leading = -ty;
                        }
                        line.translate(tx, ty);
                        if line.moved_to_new_line() {
                            end_line(&mut state.text, &mut state.chunks);
                        }
                    }
                }
                "Tm" => {
                    if let Some(matrix) = operands_as_floats(&operation.operands) {
                        line.matrix = matrix;
                        if line.moved_to_new_line() {
                            end_line(&mut state.text, &mut state.chunks);
                        }
                    }
                }
                "Tf" => {
                    if let Some(size) = operation.operands.get(1).and_then(|size| size.as_float_f64().ok()) {
                        line.font_size = size;
                        line.include_font();
                    }
                    // A malformed `Tf` yields an `Err` chunk like any other bad operand, so the
                    // page's other chunks are still returned.
                    let current_font = operation
                        .operands
                        .first()
                        .ok_or_else(|| Error::Syntax("missing font operand".to_string()))
                        .and_then(Object::as_name);
                    current_encoding = match current_font {
                        Ok(font) => scope.encodings.get(font),
                        Err(err) => {
                            state.chunks.push(Err(err));
                            None
                        }
                    };

                    if !state.text.is_empty() {
                        state.chunks.push(Ok(std::mem::take(&mut state.text)));
                    }
                }
                "Tj" | "TJ" => match current_encoding {
                    Some(encoding) => {
                        let res = collect_text(&mut state.text, encoding, &operation.operands);
                        if let Err(err) = res {
                            state.chunks.push(Err(err));
                        }
                    }
                    None => warn!("Could not decode extracted text"),
                },
                // PDF 32000-1 §9.4.3: `'` is `T* Tj` — move to the next line, then show
                // the single string operand.
                "'" => match current_encoding {
                    Some(encoding) => {
                        line.next_line();
                        end_line(&mut state.text, &mut state.chunks);
                        let res = collect_text(&mut state.text, encoding, &operation.operands);
                        if let Err(err) = res {
                            state.chunks.push(Err(err));
                        }
                    }
                    None => warn!("Could not decode extracted text"),
                },
                // PDF 32000-1 §9.4.3: `"` is `aw Tw ac Tc T* Tj`. Operands 0/1 only affect
                // rendering spacing; operand 2 is the string to show.
                "\"" => match current_encoding {
                    Some(encoding) => {
                        line.next_line();
                        end_line(&mut state.text, &mut state.chunks);
                        if let Some(string_operand) = operation.operands.get(2) {
                            let res = collect_text(&mut state.text, encoding, std::slice::from_ref(string_operand));
                            if let Err(err) = res {
                                state.chunks.push(Err(err));
                            }
                        }
                    }
                    None => warn!("Could not decode extracted text"),
                },
                // PDF 32000-1 §9.4.2: `T*` moves to the next line, approximated as `\n`
                // like the `ET` arm above.
                "T*" => {
                    line.next_line();
                    end_line(&mut state.text, &mut state.chunks);
                }
                "ET" if !state.text.ends_with('\n') => state.text.push('\n'),
                "ET" => {}
                // PDF 32000-1 §8.10: a form XObject is a content stream of its own, which
                // starts with the graphics state at `Do`.
                "Do" => {
                    let name = operation.operands.first().and_then(|name| name.as_name().ok());
                    if let Some((id, form)) = name.and_then(|name| self.find_form(&scope.resources, name)) {
                        self.extract_form_text(id, form, scope, current_encoding, line, state)?;
                    }
                }
                _ => {}
            }
        }

        Ok(())
    }

    /// The form XObject called `name` in the first of `resources` that has that name.
    fn find_form<'a>(&'a self, resources: &[&'a Dictionary], name: &[u8]) -> Option<(ObjectId, &'a Stream)> {
        let id = resources.iter().find_map(|resources| {
            let xobjects = resources.get_deref(b"XObject", self).and_then(Object::as_dict);
            xobjects
                .and_then(|xobjects| xobjects.get(name))
                .and_then(Object::as_reference)
                .ok()
        })?;
        let stream = self.get_object(id).and_then(Object::as_stream).ok()?;
        let subtype = stream.dict.get_deref(b"Subtype", self).and_then(Object::as_name);
        subtype.is_ok_and(|subtype| subtype == b"Form").then_some((id, stream))
    }

    /// Extract the text of the form `id`. A form that cannot be read is skipped, so that it
    /// does not fail a page whose own text can be read. The decompression limit still applies.
    fn extract_form_text<'a, 's>(
        &'a self, id: ObjectId, form: &'a Stream, parent: &'s TextScope<'a>,
        current_encoding: Option<&'s Encoding<'a>>, line: TextLine, state: &mut TextState<'a>,
    ) -> Result<()> {
        if state.open_forms.len() >= MAX_FORM_DEPTH || state.open_forms.contains(&id) {
            return Ok(());
        }
        let cached = match state.forms.get(&id) {
            Some(cached) => cached.clone(),
            None => {
                let read = self.read_text_form(id, form, state)?;
                state.forms.insert(id, read.clone());
                read
            }
        };
        let Some(form) = cached else {
            return Ok(());
        };
        state.charge(form.size)?;

        let first_new_chunk = state.chunks.len();
        state.open_forms.push(id);
        let scope = form.scope.as_ref().unwrap_or(parent);
        let result = self.extract_content_text(&form.content.operations, scope, current_encoding, line, state);
        state.open_forms.pop();
        for chunk in state.chunks.split_off(first_new_chunk) {
            match chunk {
                Ok(text) => state.chunks.push(Ok(text)),
                Err(err) => warn!("Could not extract text from form XObject {id:?}: {err}"),
            }
        }
        result
    }

    fn read_text_form<'a>(
        &'a self, id: ObjectId, form: &'a Stream, state: &mut TextState<'a>,
    ) -> Result<Option<Rc<TextForm<'a>>>> {
        let content = match state.budget {
            Some(budget) => form.get_plain_content_with_limit(budget),
            None => form.get_plain_content(),
        };
        if let Err(Error::Decompress(DecompressError::MemoryLimitExceeded { .. })) = content {
            return Err(state.limit_error());
        }
        let (content, size) = match content.and_then(|data| Ok((Content::decode(&data)?, data.len()))) {
            Ok(decoded) => decoded,
            Err(err) => {
                warn!("Could not read form XObject {id:?}: {err}");
                return Ok(None);
            }
        };
        // A form that only draws graphics costs its size once, however often it is drawn.
        let may_show_text = content
            .operations
            .iter()
            .any(|operation| matches!(operation.operator.as_str(), "Tj" | "TJ" | "'" | "\"" | "Do"));
        if !may_show_text {
            state.charge(size)?;
            return Ok(None);
        }
        let resources = form.dict.get_deref(b"Resources", self).and_then(Object::as_dict);
        let scope = resources.ok().map(|resources| self.form_scope(resources, state.limit));
        Ok(Some(Rc::new(TextForm { content, size, scope })))
    }

    fn form_scope<'a>(&'a self, resources: &'a Dictionary, limit: Option<usize>) -> TextScope<'a> {
        let fonts = resources.get_deref(b"Font", self).and_then(Object::as_dict);
        let encodings = fonts
            .into_iter()
            .flat_map(|fonts| fonts.iter())
            .filter_map(|(name, font)| {
                let font = self.dereference(font).and_then(|(_, font)| font.as_dict()).ok()?;
                let encoding = match limit {
                    Some(max) => font.get_font_encoding_with_limit(self, max),
                    None => font.get_font_encoding(self),
                };
                match encoding {
                    Ok(encoding) => Some((name.clone(), encoding)),
                    Err(err) => {
                        warn!("Could not read the encoding of a form's font: {err}");
                        None
                    }
                }
            })
            .collect();
        TextScope {
            resources: vec![resources],
            encodings,
        }
    }

    pub fn replace_text(
        &mut self, page_number: u32, text: &str, other_text: &str, default_str: Option<&str>,
    ) -> Result<()> {
        let page = page_number.saturating_sub(1) as usize;
        let page_id = self
            .page_iter()
            .nth(page)
            .ok_or(Error::PageNumberNotFound(page_number))?;
        let encodings: BTreeMap<Vec<u8>, Encoding> = self
            .get_page_fonts(page_id)?
            .into_iter()
            .map(|(name, font)| font.get_font_encoding(self).map(|it| (name, it)))
            .collect::<Result<BTreeMap<Vec<u8>, Encoding>>>()?;
        let content_data = self.get_page_content(page_id);
        let mut content = Content::decode(&content_data)?;
        let mut current_encoding = None;
        let mut saved_encodings = Vec::new();
        for operation in &mut content.operations {
            match operation.operator.as_ref() {
                "q" => saved_encodings.push(current_encoding),
                "Q" => current_encoding = saved_encodings.pop().unwrap_or(current_encoding),
                "Tf" => {
                    let current_font = operation
                        .operands
                        .first()
                        .ok_or_else(|| Error::Syntax("missing font operand".to_string()))?
                        .as_name()?;
                    current_encoding = encodings.get(current_font);
                }
                "Tj" | "TJ" | "'" | "\"" => match current_encoding {
                    Some(encoding) => {
                        try_to_replace_encoded_text(operation, encoding, text, other_text, default_str.unwrap_or(""))?
                    }
                    None => {
                        warn!("Could not decode extracted text, some of the occurances might not be properly replaced")
                    }
                },
                _ => {}
            }
        }
        let modified_content = content.encode()?;
        self.change_page_content(page_id, modified_content)
    }

    pub fn replace_partial_text(
        &mut self, page_number: u32, search_text: &str, replacement_text: &str, default_char: Option<&str>,
    ) -> Result<usize> {
        let page = page_number.saturating_sub(1) as usize;
        let page_id = self
            .page_iter()
            .nth(page)
            .ok_or(Error::PageNumberNotFound(page_number))?;

        let encodings: BTreeMap<Vec<u8>, Encoding> = self
            .get_page_fonts(page_id)?
            .into_iter()
            .map(|(name, font)| font.get_font_encoding(self).map(|it| (name, it)))
            .collect::<Result<BTreeMap<Vec<u8>, Encoding>>>()?;

        let content_data = self.get_page_content(page_id);
        let mut content = Content::decode(&content_data)?;
        let mut current_encoding = None;
        let mut saved_encodings = Vec::new();
        let mut replacement_count = 0;

        for operation in &mut content.operations {
            match operation.operator.as_ref() {
                "q" => saved_encodings.push(current_encoding),
                "Q" => current_encoding = saved_encodings.pop().unwrap_or(current_encoding),
                "Tf" => {
                    let current_font = operation
                        .operands
                        .first()
                        .ok_or_else(|| Error::Syntax("missing font operand".to_string()))?
                        .as_name()?;
                    current_encoding = encodings.get(current_font);
                }
                "Tj" | "TJ" | "'" | "\"" => {
                    if let Some(encoding) = current_encoding {
                        replacement_count += replace_partial_in_operation(
                            operation,
                            encoding,
                            search_text,
                            replacement_text,
                            default_char.unwrap_or("?"),
                        )?;
                    } else {
                        warn!("No encoding found for text operation");
                    }
                }
                _ => {}
            }
        }

        if replacement_count > 0 {
            let modified_content = content.encode()?;
            self.change_page_content(page_id, modified_content)?;
        }

        Ok(replacement_count)
    }

    pub fn insert_image(
        &mut self, page_id: ObjectId, img_object: Stream, position: (f32, f32), size: (f32, f32),
    ) -> Result<()> {
        let img_id = self.add_object(img_object);
        let img_name = format!("X{}", img_id.0);

        self.add_xobject(page_id, img_name.as_bytes(), img_id)?;

        let mut content = self.get_and_decode_page_content(page_id)?;
        // `position` is in page space, but content can end with another matrix or a clip in
        // effect. Isolate it unless its own `q` and `Q` already do.
        let mut depth = 0;
        let changes_state = content.operations.iter().any(|operation| {
            match operation.operator.as_str() {
                "q" => depth += 1,
                "Q" => depth -= 1,
                _ => return depth == 0,
            }
            false
        });
        if changes_state {
            content.operations.insert(0, Operation::new("q", vec![]));
            content.operations.push(Operation::new("Q", vec![]));
        }
        content.operations.push(Operation::new("q", vec![]));
        content.operations.push(Operation::new(
            "cm",
            vec![
                size.0.into(),
                0.into(),
                0.into(),
                size.1.into(),
                position.0.into(),
                position.1.into(),
            ],
        ));
        content
            .operations
            .push(Operation::new("Do", vec![Name(img_name.as_bytes().to_vec())]));
        content.operations.push(Operation::new("Q", vec![]));

        self.change_page_content(page_id, content.encode()?)
    }

    pub fn insert_form_object(&mut self, page_id: ObjectId, form_obj: Stream) -> Result<()> {
        let form_id = self.add_object(form_obj);
        let form_name = format!("X{}", form_id.0);

        let mut content = self.get_and_decode_page_content(page_id)?;
        content.operations.insert(0, Operation::new("q", vec![]));
        content.operations.push(Operation::new("Q", vec![]));
        content
            .operations
            .push(Operation::new("Do", vec![Name(form_name.as_bytes().to_vec())]));
        let modified_content = content.encode()?;
        self.add_xobject(page_id, form_name, form_id)?;

        self.change_page_content(page_id, modified_content)
    }
}
const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// The text line matrix, font size and leading that `extract_text` follows to tell
/// where the text moves to a new line (PDF 32000-1 §9.4.2), and where the current line's
/// baseline starts.
#[derive(Clone, Copy)]
struct TextLine {
    matrix: [f64; 6],
    font_size: f64,
    leading: f64,
    /// Origin of the current line's baseline: its first run, or a later run in a larger
    /// font, such as the text after a footnote mark. In the space `Tm` operands are given in.
    start: [f64; 2],
    /// Font height of the run at `start`, in the same space.
    start_height: f64,
    /// Direction of the current line's baseline, in the same space.
    direction: [f64; 2],
    /// Largest font height used on the current line, in the same space.
    height: f64,
}

impl Default for TextLine {
    fn default() -> Self {
        TextLine {
            matrix: IDENTITY,
            font_size: 0.0,
            leading: 0.0,
            start: [0.0, 0.0],
            start_height: 0.0,
            direction: [1.0, 0.0],
            height: 0.0,
        }
    }
}

impl TextLine {
    /// Move the line origin by `(tx, ty)` in text space, as `Td` does.
    fn translate(&mut self, tx: f64, ty: f64) {
        let [a, b, c, d, e, f] = self.matrix;
        self.matrix[4] = tx * a + ty * c + e;
        self.matrix[5] = tx * b + ty * d + f;
    }

    /// Move to the next line, as `T*` does.
    fn next_line(&mut self) {
        self.translate(0.0, -self.leading);
        self.start_line();
    }

    /// Take the current origin as the start of a new line.
    fn start_line(&mut self) {
        self.start = [self.matrix[4], self.matrix[5]];
        self.direction = [self.matrix[0], self.matrix[1]];
        self.start_height = self.font_height();
        self.height = self.start_height;
    }

    /// Count the current font, set by `Tf` or scaled by `Tm`, in the current line's height.
    fn include_font(&mut self) {
        self.height = self.height.max(self.font_height());
    }

    /// The font size scaled by the line matrix's y axis.
    fn font_height(&self) -> f64 {
        self.font_size * self.matrix[2].hypot(self.matrix[3])
    }

    /// Whether the origin now lies on another line than the current line's start; if so,
    /// it starts a new line there. A baseline turned to another direction is a new line.
    /// Lines advance down the text space y axis: a move down by at least half the height of
    /// the fonts on the line, the current one included, is a new line, and so is a move up
    /// by the whole height of the fonts used on the line so far, while a smaller move is a
    /// raised or lowered run such as a superscript or a subscript. Measuring from the line's
    /// baseline rather than from the last run keeps nested scripts and a subscript that
    /// follows a superscript on the line.
    fn moved_to_new_line(&mut self) -> bool {
        let [a, b, c, d, e, f] = self.matrix;
        let det = a * d - b * c;
        // A singular matrix draws nothing, so it does not move the text anywhere.
        if det == 0.0 {
            return false;
        }
        let [da, db] = self.direction;
        let turned = (da * b - db * a).abs() > 0.01 * a.hypot(b) * da.hypot(db);
        // The move along the text space y axis, scaled to the same units as `height`.
        let dy = (a * (f - self.start[1]) - b * (e - self.start[0])) / det * c.hypot(d);
        let down = self.height.max(self.font_height()) / 2.0;
        let new_line = turned || dy != 0.0 && (dy <= -down || dy >= self.height);
        if new_line {
            self.start_line();
        } else {
            if self.font_height() > self.start_height {
                self.start = [e, f];
                self.start_height = self.font_height();
            }
            self.include_font();
        }
        new_line
    }
}

fn operands_as_floats<const N: usize>(operands: &[Object]) -> Option<[f64; N]> {
    let mut floats = [0.0; N];
    if operands.len() != N {
        return None;
    }
    for (float, operand) in floats.iter_mut().zip(operands) {
        *float = operand.as_float_f64().ok()?;
    }
    Some(floats)
}

/// End the line being collected. If no text is currently being collected, as right after
/// a `Tf`, end the previous chunk instead.
fn end_line(current_text: &mut String, chunks: &mut [Result<String>]) {
    let text = if current_text.is_empty() {
        match chunks.last_mut() {
            Some(Ok(previous)) => previous,
            _ => return,
        }
    } else {
        current_text
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
}

fn collect_text(text: &mut String, encoding: &Encoding, operands: &[Object]) -> Result<()> {
    for operand in operands.iter() {
        match operand {
            Object::String(bytes, _) => {
                encoding.write_to_string(bytes, text)?;
            }
            Object::Array(arr) => {
                collect_text(text, encoding, arr)?;
                text.push(' ');
            }
            // A TJ adjustment is a number in thousandths of text space, written as an
            // integer or a real (ISO 32000-1, 9.4.3); a large negative one moves the next
            // glyph right far enough to read as a word break.
            Object::Integer(i) if *i < -100 => {
                text.push(' ');
            }
            Object::Real(r) if *r < -100.0 => {
                text.push(' ');
            }
            _ => {}
        }
    }
    Ok(())
}

/// The characters of `s` starting at character index `start`, up to `len` of
/// them. Indices are counted in characters, not bytes, so a multi-byte
/// character is never split. Note that `len == 0` yields one character, not
/// none; this is long-standing behavior relied on by the sole caller.
pub fn substr(s: &str, start: usize, len: usize) -> &str {
    let mut indices = s.char_indices();

    for _ in 0..start {
        if indices.next().is_none() {
            return "";
        }
    }

    let Some((start_idx, _)) = indices.next() else {
        return "";
    };

    let end_idx = indices
        .nth(len.saturating_sub(1))
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());

    &s[start_idx..end_idx]
}

/// Everything from character index `start` to the end of `s`.
pub fn substring(s: &str, start: usize) -> &str {
    s.char_indices().nth(start).map(|(idx, _)| &s[idx..]).unwrap_or("")
}

fn encode(encoding: &Encoding, txt: &str, default_str: &str) -> Vec<u8> {
    let mut chars = txt.chars();
    match (chars.next(), chars.next()) {
        // More than one character: encode each on its own, into one buffer.
        (Some(first), Some(second)) => {
            let mut result = Vec::with_capacity(txt.len());
            result.extend_from_slice(&encode_one(encoding, first, default_str));
            result.extend_from_slice(&encode_one(encoding, second, default_str));
            for c in chars {
                result.extend_from_slice(&encode_one(encoding, c, default_str));
            }
            result
        }
        // Exactly one character: encode it directly.
        (Some(c), None) => encode_one(encoding, c, default_str),
        // Empty: nothing to encode, but keep the caller's fallback contract.
        (None, _) => {
            let encoded = Document::encode_text(encoding, txt);
            if encoded.is_empty() {
                Document::encode_text(encoding, default_str)
            } else {
                encoded
            }
        }
    }
}

/// Encode a single character, falling back to `default_str` when the encoding
/// has no entry for it.
fn encode_one(encoding: &Encoding, c: char, default_str: &str) -> Vec<u8> {
    // A scratch buffer, so the common one-character case does not allocate a
    // `String` per character on the text-extraction path.
    let mut scratch = [0u8; 4];
    let encoded_bytes = Document::encode_text(encoding, c.encode_utf8(&mut scratch));

    if !encoded_bytes.is_empty() {
        encoded_bytes
    } else {
        Document::encode_text(encoding, default_str)
    }
}

fn try_to_replace_encoded_text(
    operation: &mut Operation, encoding: &Encoding, text_to_replace: &str, replacement: &str, default_str: &str,
) -> Result<()> {
    for operand in &mut operation.operands {
        match operand {
            Object::String(bytes, _) => {
                let decoded_text = Document::decode_text(encoding, bytes)?;
                if decoded_text == text_to_replace {
                    let encoded_bytes = encode(encoding, replacement, default_str);
                    *bytes = encoded_bytes;
                }
            }
            Object::Array(arr) => {
                let mut str_collected = String::new();
                collect_text(&mut str_collected, encoding, arr)?;
                if str_collected == text_to_replace {
                    // The `Object::String` count in a `TJ` array need not match the decoded
                    // character count, and kerning entries are interleaved. Least bad option:
                    // fill the first string slot with the whole replacement, empty the rest,
                    // and leave the kerning entries in place.
                    let encoded_replacement = encode(encoding, replacement, default_str);
                    let mut placed = false;
                    for item in arr.iter_mut() {
                        if let Object::String(bytes, _f) = item {
                            if placed {
                                *bytes = Vec::new();
                            } else {
                                bytes.clone_from(&encoded_replacement);
                                placed = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    Ok(())
}

fn replace_partial_in_operation(
    operation: &mut Operation, encoding: &Encoding, search_text: &str, replacement_text: &str, default_char: &str,
) -> Result<usize> {
    let mut replacement_count = 0;

    for operand in &mut operation.operands {
        match operand {
            Object::String(bytes, _) => {
                let decoded_text = Document::decode_text(encoding, bytes)?;
                if decoded_text.contains(search_text) {
                    let new_text = decoded_text.replace(search_text, replacement_text);
                    let encoded_bytes = encode_with_fallback(encoding, &new_text, default_char);
                    *bytes = encoded_bytes;
                    replacement_count += decoded_text.matches(search_text).count();
                }
            }
            Object::Array(arr) => {
                replacement_count +=
                    replace_partial_in_array(arr, encoding, search_text, replacement_text, default_char)?;
            }
            _ => {}
        }
    }

    Ok(replacement_count)
}

fn replace_partial_in_array(
    arr: &mut [Object], encoding: &Encoding, search_text: &str, replacement_text: &str, default_char: &str,
) -> Result<usize> {
    let mut replacement_count = 0;

    for item in arr.iter_mut() {
        if let Object::String(bytes, _) = item {
            let decoded_text = Document::decode_text(encoding, bytes)?;
            if decoded_text.contains(search_text) {
                let new_text = decoded_text.replace(search_text, replacement_text);
                let encoded_bytes = encode_with_fallback(encoding, &new_text, default_char);
                *bytes = encoded_bytes;
                replacement_count += decoded_text.matches(search_text).count();
            }
        }
    }

    Ok(replacement_count)
}

fn encode_with_fallback(encoding: &Encoding, text: &str, default_char: &str) -> Vec<u8> {
    let encoded = Document::encode_text(encoding, text);
    if !encoded.is_empty() {
        return encoded;
    }

    encode(encoding, text, default_char)
}

/// Decode a cross-reference stream, bounding its decompressed content by
/// [`DEFAULT_MAX_DECOMPRESSED_SIZE`](crate::DEFAULT_MAX_DECOMPRESSED_SIZE).
pub fn decode_xref_stream(stream: Stream) -> Result<(Xref, Dictionary)> {
    decode_xref_stream_with_limit(stream, Some(DEFAULT_MAX_DECOMPRESSED_SIZE))
}

/// Decode a cross-reference stream, rejecting it if its decompressed content
/// would exceed `max_decompressed_size` bytes. `None` means no limit. Cross-reference
/// streams are decoded early during loading, so this bounds the memory a `/XRef`
/// stream can use.
pub fn decode_xref_stream_with_limit(
    mut stream: Stream, max_decompressed_size: Option<usize>,
) -> Result<(Xref, Dictionary)> {
    if stream.is_compressed() {
        match max_decompressed_size {
            Some(max) => stream.decompress_with_limit(max)?,
            None => stream.decompress()?,
        }
    }
    let mut dict = stream.dict;
    let mut reader = Cursor::new(stream.content);
    let size = dict
        .get(b"Size")
        .and_then(Object::as_i64)
        .map_err(|_| ParseError::InvalidXref)?;
    let mut xref = Xref::new(size as u32, XrefType::CrossReferenceStream);
    {
        let section_indice = dict
            .get(b"Index")
            .and_then(parse_integer_array)
            .unwrap_or_else(|_| vec![0, size]);
        let field_widths = dict
            .get(b"W")
            .and_then(parse_integer_array)
            .map_err(|_| ParseError::InvalidXref)?;

        // Each width is a byte count for one xref-stream field; 8 covers the full u64/i64 range.
        // Bound them before sizing a Vec, or a crafted stream requests up to 2^64-1 bytes per field.
        const MAX_XREF_FIELD_WIDTH: i64 = 8;
        if field_widths.len() < 3
            || field_widths[0].is_negative()
            || field_widths[1].is_negative()
            || field_widths[2].is_negative()
            || field_widths[0] > MAX_XREF_FIELD_WIDTH
            || field_widths[1] > MAX_XREF_FIELD_WIDTH
            || field_widths[2] > MAX_XREF_FIELD_WIDTH
        {
            return Err(ParseError::InvalidXref.into());
        }

        // Total bytes one entry consumes. With every width zero the loop below would spin on
        // attacker-controlled /Index counts forever, so reject it (also avoids a division by zero).
        let entry_width = (field_widths[0] + field_widths[1] + field_widths[2]) as usize;
        if entry_width == 0 {
            return Err(ParseError::InvalidXref.into());
        }

        let index_entries = section_indice
            .as_chunks::<2>()
            .0
            .iter()
            .try_fold(0_usize, |total, section| {
                let count = usize::try_from(section[1]).map_err(|_| ParseError::InvalidXref)?;
                total.checked_add(count).ok_or(ParseError::InvalidXref)
            })?;
        // Validate the total before inserting anything so multiple plausible /Index sections
        // cannot overrun the body. Records narrower than three bytes are rejected to limit
        // amplification; lopdf's writer emits /W [1 4 2], so its own output is unaffected.
        const MIN_ENTRY_WIDTH: usize = 3;
        if index_entries > reader.get_ref().len() / entry_width.max(MIN_ENTRY_WIDTH) {
            return Err(ParseError::InvalidXref.into());
        }

        let mut bytes1 = vec![0_u8; field_widths[0] as usize];
        let mut bytes2 = vec![0_u8; field_widths[1] as usize];
        let mut bytes3 = vec![0_u8; field_widths[2] as usize];

        for section in section_indice.as_chunks::<2>().0 {
            let start = section[0];
            let count = section[1];
            let mut skipped = 0usize;

            for j in 0..count {
                let entry_type = if !bytes1.is_empty() {
                    read_big_endian_integer(&mut reader, bytes1.as_mut_slice())?
                } else {
                    1
                };
                let entry = match entry_type {
                    0 => {
                        // free object
                        read_big_endian_integer(&mut reader, bytes2.as_mut_slice())?;
                        read_big_endian_integer(&mut reader, bytes3.as_mut_slice())?;
                        Some(XrefEntry::Free)
                    }
                    1 => {
                        // normal object
                        let offset = read_big_endian_integer(&mut reader, bytes2.as_mut_slice())?;
                        let generation = if !bytes3.is_empty() {
                            read_big_endian_integer(&mut reader, bytes3.as_mut_slice())?
                        } else {
                            0
                        } as u16;
                        Some(XrefEntry::Normal { offset, generation })
                    }
                    2 => {
                        // compressed object
                        let container = read_big_endian_integer(&mut reader, bytes2.as_mut_slice())?;
                        let index = read_big_endian_integer(&mut reader, bytes3.as_mut_slice())? as u16;
                        Some(XrefEntry::Compressed { container, index })
                    }
                    _ => {
                        // unknown types are null references, but their fields still take up space
                        read_big_endian_integer(&mut reader, bytes2.as_mut_slice())?;
                        read_big_endian_integer(&mut reader, bytes3.as_mut_slice())?;
                        None
                    }
                };
                // `start` is untrusted, as in a cross-reference table: `start + j` can overflow,
                // and a `start` outside the u32 range would truncate into a valid-looking number.
                if let Some(entry) = entry {
                    match start.checked_add(j).and_then(|id| u32::try_from(id).ok()) {
                        Some(id) => xref.insert(id, entry),
                        None => skipped += 1,
                    }
                }
            }
            if skipped > 0 {
                warn!(
                    "cross-reference stream section starting at {start} has {skipped} entr{} with an object number outside u32; skipping",
                    if skipped == 1 { "y" } else { "ies" }
                );
            }
        }
    }
    dict.remove(b"Length");
    dict.remove(b"W");
    dict.remove(b"Index");
    Ok((xref, dict))
}

fn read_big_endian_integer(reader: &mut Cursor<Vec<u8>>, buffer: &mut [u8]) -> Result<u32> {
    reader.read_exact(buffer)?;
    let mut value = 0;
    for &mut byte in buffer {
        value = (value << 8) + u32::from(byte);
    }
    Ok(value)
}

fn parse_integer_array(array: &Object) -> Result<Vec<i64>> {
    let array = array.as_array()?;
    let mut out = Vec::with_capacity(array.len());

    for n in array {
        out.push(n.as_i64()?);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn insert_image_ignores_the_matrix_the_content_leaves() {
        use crate::content::{Content, Operation};
        use crate::creator::tests::create_document_with_operations;
        use crate::{Dictionary, Document, Stream};

        // Skia, the PDF writer in Chrome, starts a page with this flip, without a `q` before it.
        let flip = Operation::new(
            "cm",
            vec![1.into(), 0.into(), 0.into(), (-1).into(), 0.into(), 792.into()],
        );
        let mut doc = create_document_with_operations(vec![flip]);
        let page_id = doc.page_iter().next().unwrap();
        let operators = |doc: &Document| -> String {
            let content = Content::decode(&doc.get_page_content(page_id)).unwrap();
            let operators: Vec<_> = content.operations.into_iter().map(|op| op.operator).collect();
            operators.join(" ")
        };
        let image = Stream::new(Dictionary::new(), vec![]);

        doc.insert_image(page_id, image.clone(), (10.0, 20.0), (30.0, 40.0))
            .unwrap();
        assert_eq!(operators(&doc), "q cm Q q cm Do Q");

        // The content is isolated now, so another image does not nest it deeper.
        doc.insert_image(page_id, image, (50.0, 60.0), (30.0, 40.0)).unwrap();
        assert_eq!(operators(&doc), "q cm Q q cm Do Q q cm Do Q");
    }

    #[cfg(not(feature = "async"))]
    #[test]
    fn load_and_save() {
        use crate::Document;
        use crate::creator::tests::{create_document, save_document};

        // test load_from() and save_to()
        use std::fs::File;
        use std::io::Cursor;
        // Create temporary folder to store file.
        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("test_1_load_and_save.pdf");

        let mut doc = create_document();

        save_document(&file_path, &mut doc);

        let in_file = File::open(file_path).unwrap();
        let mut in_doc = Document::load_from(in_file).unwrap();

        let out_buf = Vec::new();
        let mut memory_cursor = Cursor::new(out_buf);
        in_doc.save_to(&mut memory_cursor).unwrap();
        // Check if saved file is not an empty bytes vector.
        assert!(!memory_cursor.get_ref().is_empty());
    }

    #[test]
    fn extract_text_chunks() {
        use crate::creator::tests::create_document_with_texts;

        let text1 = "Hello world!";
        let text2 = "Ferris is the best!";
        let doc = create_document_with_texts(&[text1, text2]);
        let extracted_texts = doc.extract_text_chunks(&[1, 2]);
        assert_eq!(extracted_texts.len(), 2);
        assert_eq!(
            [
                extracted_texts[0].as_ref().unwrap().trim(),
                extracted_texts[1].as_ref().unwrap().trim()
            ],
            [text1, text2]
        );
    }

    #[test]
    fn extract_text_concatenates_text_from_multiple_pages() {
        use crate::creator::tests::create_document_with_texts;

        let text1 = "Hello world!";
        let text2 = "Ferris is the best!";
        let doc = create_document_with_texts(&[text1, text2]);
        let extracted_text = doc.extract_text(&[1, 2]);
        assert_eq!(extracted_text.unwrap(), format!("{text1}\n{text2}\n"));
    }

    /// ISO 32000-1 §9.7.5.2 — the codes of a Type 0 font whose `/Encoding` is a
    /// predefined Unicode CMap (here `UniJIS-UCS2-H`) are UCS-2 values, so
    /// the text can be extracted without a `/ToUnicode` CMap.
    #[test]
    fn extract_text_decodes_type0_font_with_predefined_unicode_cmap() {
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;
        use crate::{Object, StringFormat};

        let mut doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new(
                "Tj",
                vec![Object::String(vec![0x65, 0xE5, 0x67, 0x2C], StringFormat::Hexadecimal)],
            ),
            Operation::new("ET", vec![]),
        ]);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Subtype", "Type0");
        font.set("BaseFont", "KozMinPr6N-Regular");
        font.set("Encoding", "UniJIS-UCS2-H");

        let text = doc.extract_text(&[1]).unwrap();
        assert_eq!(text.trim(), "日本");
    }

    const BOMB_MIB: usize = 1024 * 1024;

    /// A FlateDecode-compressed stream that inflates to `target` zero-bytes, built
    /// by streaming zeros through the compressor so the test process never holds
    /// `target` bytes at once.
    fn flate_bomb(target: usize) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        let zeros = [0u8; 64 * 1024];
        let mut remaining = target;
        while remaining > 0 {
            let n = remaining.min(zeros.len());
            encoder.write_all(&zeros[..n]).unwrap();
            remaining -= n;
        }
        encoder.finish().unwrap()
    }

    /// A `create_document_with_texts` document whose first page's content stream
    /// has been swapped for a FlateDecode bomb that inflates to `target` bytes.
    fn doc_with_page_content_bomb(target: usize) -> crate::Document {
        use crate::{Dictionary, Object, Stream};

        let mut doc = create_document_with_texts(&["Hello"]);
        let page_id = *doc.get_pages().get(&1).expect("page 1 exists");
        let content_id = doc.get_page_contents(page_id)[0];
        let mut dict = Dictionary::new();
        dict.set("Filter", "FlateDecode");
        doc.objects
            .insert(content_id, Object::Stream(Stream::new(dict, flate_bomb(target))));
        doc
    }

    /// A `create_document_with_texts` document whose font carries a `/ToUnicode`
    /// CMap that is a FlateDecode bomb. Font encodings are resolved (and thus this
    /// stream is decoded) during text extraction, *before* the page content — so
    /// this exercises a decompression vector distinct from page content.
    fn doc_with_tounicode_font_bomb(target: usize) -> crate::Document {
        use crate::{Dictionary, Object, Stream};

        let mut doc = create_document_with_texts(&["Hello"]);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");

        let mut tounicode_dict = Dictionary::new();
        tounicode_dict.set("Filter", "FlateDecode");
        let tounicode_id = doc.add_object(Object::Stream(Stream::new(tounicode_dict, flate_bomb(target))));

        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("ToUnicode", Object::Reference(tounicode_id));
        doc
    }

    use crate::creator::tests::create_document_with_texts;

    /// Under a generous limit, `extract_text_with_limit` returns exactly the same
    /// text as `extract_text`.
    #[test]
    fn extract_text_with_limit_matches_unbounded_under_limit() {
        use crate::creator::tests::create_document_with_texts;

        let text1 = "Hello world!";
        let text2 = "Ferris is the best!";
        let doc = create_document_with_texts(&[text1, text2]);

        let bounded = doc.extract_text_with_limit(&[1, 2], BOMB_MIB).unwrap();
        let unbounded = doc.extract_text(&[1, 2]).unwrap();
        assert_eq!(bounded, unbounded);
    }

    /// A page-content decompression bomb is rejected end-to-end by
    /// `extract_text_with_limit` instead of inflating without bound.
    #[test]
    fn extract_text_with_limit_rejects_page_content_bomb() {
        use crate::{DecompressError, Error};

        let doc = doc_with_page_content_bomb(32 * BOMB_MIB);

        match doc.extract_text_with_limit(&[1], 4 * BOMB_MIB).map(|s| s.len()) {
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) => {
                assert_eq!(limit, 4 * BOMB_MIB);
            }
            other => panic!("expected MemoryLimitExceeded, got {other:?}"),
        }
    }

    /// The chunked variant surfaces the same bomb as an `Err` chunk rather than
    /// panicking or silently truncating.
    #[test]
    fn extract_text_chunks_with_limit_surfaces_limit_error() {
        use crate::{DecompressError, Error};

        let doc = doc_with_page_content_bomb(32 * BOMB_MIB);
        let chunks = doc.extract_text_chunks_with_limit(&[1], 4 * BOMB_MIB);

        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                Err(Error::Decompress(DecompressError::MemoryLimitExceeded { .. }))
            )),
            "expected a MemoryLimitExceeded error chunk"
        );
    }

    /// A bomb reached through a font's `/ToUnicode` CMap (decoded during encoding
    /// resolution, before page content) is also bounded by `extract_text_with_limit`
    /// — otherwise the "safe for untrusted input" guarantee has a hole.
    #[test]
    fn extract_text_with_limit_rejects_tounicode_font_bomb() {
        use crate::{DecompressError, Error};

        let doc = doc_with_tounicode_font_bomb(32 * BOMB_MIB);

        match doc.extract_text_with_limit(&[1], 4 * BOMB_MIB).map(|s| s.len()) {
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) => {
                assert_eq!(limit, 4 * BOMB_MIB);
            }
            other => panic!("expected MemoryLimitExceeded from ToUnicode font bomb, got {other:?}"),
        }
    }

    /// `extract_text` bounds page content by `DEFAULT_MAX_DECOMPRESSED_SIZE` without
    /// the caller opting in, so a bomb just over the default is rejected.
    #[test]
    fn extract_text_rejects_page_content_bomb_by_default() {
        use crate::{DEFAULT_MAX_DECOMPRESSED_SIZE, DecompressError, Error};

        let doc = doc_with_page_content_bomb(DEFAULT_MAX_DECOMPRESSED_SIZE + BOMB_MIB);

        match doc.extract_text(&[1]).map(|s| s.len()) {
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) => {
                assert_eq!(limit, DEFAULT_MAX_DECOMPRESSED_SIZE);
            }
            other => panic!("expected MemoryLimitExceeded at the default limit, got {other:?}"),
        }
    }

    /// `extract_text_chunks` applies the same default bound and reports it as an
    /// `Err` chunk.
    #[test]
    fn extract_text_chunks_rejects_page_content_bomb_by_default() {
        use crate::{DEFAULT_MAX_DECOMPRESSED_SIZE, DecompressError, Error};

        let doc = doc_with_page_content_bomb(DEFAULT_MAX_DECOMPRESSED_SIZE + BOMB_MIB);
        let chunks = doc.extract_text_chunks(&[1]);

        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit }))
                    if *limit == DEFAULT_MAX_DECOMPRESSED_SIZE
            )),
            "expected a MemoryLimitExceeded error chunk at the default limit"
        );
    }

    #[test]
    fn test_replace_partial_text() {
        use crate::creator::tests::create_document_with_texts;

        let mut doc = create_document_with_texts(&["Hello World! Hello Universe!"]);
        let replacements = doc.replace_partial_text(1, "Hello", "Hi", None).unwrap();
        assert_eq!(replacements, 2); // Should replace both occurrences

        let extracted_text = doc.extract_text(&[1]).unwrap();
        assert!(extracted_text.contains("Hi World! Hi Universe!"));
    }

    /// `'` and `"` show a string as `Tj` does (ISO 32000-1, 9.4.3), so both replace methods
    /// change their text too.
    #[test]
    fn replace_text_changes_text_shown_with_the_quote_operators() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let mut doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("'", vec![Object::string_literal("first")]),
            Operation::new("\"", vec![0.into(), 0.into(), Object::string_literal("second")]),
            Operation::new("ET", vec![]),
        ]);

        doc.replace_text(1, "first", "one", None).unwrap();
        assert_eq!(doc.replace_partial_text(1, "second", "two", None).unwrap(), 1);
        assert_eq!(doc.replace_partial_text(1, "one", "1st", None).unwrap(), 1);
        doc.replace_text(1, "two", "2nd", None).unwrap();

        let text = doc.extract_text(&[1]).unwrap();
        assert!(text.contains("1st\n2nd"), "{text:?}");
    }

    /// PDF 1.7 / ISO 32000-1 §9.4.3 — `'` is equivalent to `T* Tj`:
    /// move to the next line and show a string. extract_text should
    /// recover the string operand and emit a line break before it.
    #[test]
    fn extract_text_handles_apostrophe_show_text_op() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal("first")]),
            Operation::new("'", vec![Object::string_literal("second")]),
            Operation::new("'", vec![Object::string_literal("third")]),
            Operation::new("ET", vec![]),
        ]);

        let text = doc.extract_text(&[1]).unwrap();
        assert!(text.contains("first"), "Tj string lost: {text:?}");
        assert!(text.contains("second"), "first ' string lost: {text:?}");
        assert!(text.contains("third"), "second ' string lost: {text:?}");
    }

    /// PDF 1.7 / ISO 32000-1 §9.4.3 — `"` is equivalent to
    /// `aw Tw ac Tc T* Tj` with operands `[aw, ac, string]`. extract_text
    /// should recover operand index 2 (the string); operands 0 and 1 set
    /// rendering spacing and don't affect the extracted character sequence.
    #[test]
    fn extract_text_handles_quote_show_text_op() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new("\"", vec![0.into(), 0.into(), Object::string_literal("from-quote-op")]),
            Operation::new("ET", vec![]),
        ]);

        let text = doc.extract_text(&[1]).unwrap();
        assert!(text.contains("from-quote-op"), "\" string operand lost: {text:?}");
    }

    /// PDF 1.7 / ISO 32000-1 §9.4.2 — `T*` moves to the start of the
    /// next line. For text extraction we approximate as `\n`, so a
    /// `Tj T* Tj` sequence should produce two strings separated by a
    /// newline rather than running together.
    #[test]
    fn extract_text_preserves_line_breaks_for_t_star() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal("line-one")]),
            Operation::new("T*", vec![]),
            Operation::new("Tj", vec![Object::string_literal("line-two")]),
            Operation::new("ET", vec![]),
        ]);

        let text = doc.extract_text(&[1]).unwrap();
        let one = text.find("line-one").expect("line-one missing");
        let two = text.find("line-two").expect("line-two missing");
        assert!(one < two, "order wrong: {text:?}");
        let between = &text[one + "line-one".len()..two];
        assert!(
            between.contains('\n'),
            "T* did not insert a line break between Tj strings: between={between:?}"
        );
    }

    fn extract_text_of_operations(operations: Vec<crate::content::Operation>) -> String {
        crate::creator::tests::create_document_with_operations(operations)
            .extract_text(&[1])
            .unwrap()
    }

    fn op(operator: &str, operands: Vec<crate::Object>) -> crate::content::Operation {
        crate::content::Operation::new(operator, operands)
    }

    fn show(text: &str) -> crate::content::Operation {
        op("Tj", vec![crate::Object::string_literal(text)])
    }

    /// PDF 32000-1 §9.4.2 — `Td` and `TD` start a new line when they move the text down by
    /// a line, so two lines do not run together.
    #[test]
    fn extract_text_breaks_the_line_at_a_vertical_td_or_td_move() {
        for moving in ["Td", "TD"] {
            let text = extract_text_of_operations(vec![
                op("BT", vec![]),
                op("Tf", vec!["F1".into(), 12.into()]),
                op("Td", vec![50.into(), 700.into()]),
                show("Line one"),
                op(moving, vec![0.into(), (-14).into()]),
                show("Line two"),
                op(moving, vec![0.into(), (-14).into()]),
                show("Line three"),
                op("ET", vec![]),
            ]);
            assert_eq!(text, "Line one\nLine two\nLine three\n", "{moving}");
        }
    }

    /// A `Tm` that puts the text on another baseline starts a new line; one that stays on
    /// the baseline does not.
    #[test]
    fn extract_text_breaks_the_line_at_a_tm_to_another_baseline() {
        let tm = |x: i64, y: i64| op("Tm", vec![1.into(), 0.into(), 0.into(), 1.into(), x.into(), y.into()]);
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            op("Tf", vec!["F1".into(), 12.into()]),
            tm(50, 700),
            show("Line one"),
            tm(120, 700),
            show(" continued"),
            tm(50, 686),
            show("Line two"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "Line one continued\nLine two\n");
    }

    /// The line break falls after the text of the previous font run when a `Tf` comes
    /// between the move and the next string, and a move along the line or a raised run
    /// (less than half the font size) does not break it.
    #[test]
    fn extract_text_keeps_a_line_across_horizontal_and_small_moves() {
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            op("Tf", vec!["F1".into(), 12.into()]),
            op("Td", vec![50.into(), 700.into()]),
            show("x"),
            op("Td", vec![6.into(), 4.into()]),
            show("2"),
            op("Td", vec![40.into(), 0.into()]),
            show(" end"),
            op("Td", vec![(-46).into(), (-18).into()]),
            op("Tf", vec!["F1".into(), 12.into()]),
            show("next"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "x2 end\nnext\n");
    }

    /// `T*` moves by the leading, so a `Tm` back to the baseline `T*` left is not a new line.
    #[test]
    fn extract_text_follows_the_leading_across_t_star() {
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            op("Tf", vec!["F1".into(), 12.into()]),
            op("TL", vec![14.into()]),
            op("Td", vec![50.into(), 700.into()]),
            show("one"),
            op("T*", vec![]),
            show("two"),
            op(
                "Tm",
                vec![1.into(), 0.into(), 0.into(), 1.into(), 90.into(), 686.into()],
            ),
            show(" three"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "one\ntwo three\n");
    }

    /// TeX raises a superscript over a subscript, and a nested superscript, by more than
    /// half the font size; they stay on the line, and the line goes on after them.
    #[test]
    fn extract_text_keeps_stacked_and_nested_scripts_on_the_line() {
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            op("Tf", vec!["F1".into(), 10.into()]),
            op("Td", vec![50.into(), 700.into()]),
            show("a"),
            op("Tf", vec!["F1".into(), 7.into()]),
            op("Td", vec![5.into(), 5.175.into()]),
            show("(n)"),
            op("Td", vec![0.into(), (-7.952).into()]),
            show("i,j"),
            op("Tf", vec!["F1".into(), 10.into()]),
            op("Td", vec![15.into(), 2.777.into()]),
            show(" and e"),
            op("Tf", vec!["F1".into(), 7.into()]),
            op("Td", vec![24.into(), 3.615.into()]),
            show("-x"),
            op("Tf", vec!["F1".into(), 5.into()]),
            op("Td", vec![10.into(), 3.007.into()]),
            show("2"),
            op("Tf", vec!["F1".into(), 10.into()]),
            op("Td", vec![8.into(), (-6.622).into()]),
            show(" end"),
            op("Tf", vec!["F1".into(), 7.into()]),
            op("Td", vec![(-62).into(), (-8.4).into()]),
            show("*"),
            op("Tf", vec!["F1".into(), 10.into()]),
            op("Td", vec![4.into(), (-3.6).into()]),
            show("Note T"),
            op("Td", vec![10.into(), (-2.2).into()]),
            show("E"),
            op("Td", vec![6.into(), 2.2.into()]),
            show("X"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "a(n)i,j and e-x2 end\n*Note TEX\n");
    }

    /// A producer that scales each run with `Tm`, sets `Tf` after it and flips the y axis
    /// keeps a superscript on the line and breaks at the next baseline.
    #[test]
    fn extract_text_measures_tm_runs_by_their_scaled_font_height() {
        let tm = |size: f64, x: f64, y: f64| {
            op(
                "Tm",
                vec![size.into(), 0.into(), 0.into(), (-size).into(), x.into(), y.into()],
            )
        };
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            tm(10.0, 100.0, 135.0),
            op("Tf", vec!["F1".into(), 1.into()]),
            show("x"),
            tm(7.0, 105.0, 131.4),
            show("2"),
            tm(10.0, 110.0, 135.0),
            show(" and"),
            tm(10.0, 100.0, 147.0),
            show("next"),
            tm(6.0, 100.0, 155.0),
            show("1"),
            tm(9.0, 104.0, 159.0),
            show("Note"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "x2 and\nnext\n1Note\n");
    }

    /// A `Tm` that turns the baseline starts a new line, and lines of rotated text break
    /// where they move down their own y axis.
    #[test]
    fn extract_text_breaks_the_line_where_the_baseline_turns() {
        let tm = |a: i64, b: i64, x: i64, y: i64| {
            op(
                "Tm",
                vec![a.into(), b.into(), (-b).into(), a.into(), x.into(), y.into()],
            )
        };
        let text = extract_text_of_operations(vec![
            op("BT", vec![]),
            op("Tf", vec!["F1".into(), 10.into()]),
            tm(1, 0, 50, 700),
            show("Rotated:"),
            tm(0, 1, 100, 700),
            show("up"),
            op("Td", vec![0.into(), (-12).into()]),
            show("down"),
            tm(1, 0, 130, 700),
            show("back"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "Rotated:\nup\ndown\nback\n");
    }

    /// A one-page document with a second font `F2`, which shows the codes of `abc` as "xyz".
    fn doc_with_two_fonts(operations: Vec<crate::content::Operation>) -> crate::Document {
        use crate::Object;

        let mut doc = crate::creator::tests::create_document_with_operations(operations);
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
            "Encoding" => dictionary! {
                "Differences" => vec![97.into(), "x".into(), "y".into(), "z".into()],
            },
        });
        let page_id = doc.page_iter().next().unwrap();
        let resources = doc.get_or_create_resources(page_id).unwrap().as_dict_mut().unwrap();
        let fonts = resources.get_mut(b"Font").and_then(Object::as_dict_mut).unwrap();
        fonts.set("F2", font_id);
        doc
    }

    /// `Q` restores the font that was set before the matching `q` (ISO 32000-1, 8.4.2 and
    /// 9.3.1), at every nesting level. A `Q` without a `q` changes nothing.
    #[test]
    fn extract_text_restores_the_font_at_the_end_of_a_saved_state() {
        let text = doc_with_two_fonts(vec![
            op("Q", vec![]),
            op("Tf", vec!["F1".into(), 12.into()]),
            op("q", vec![]),
            op("Tf", vec!["F2".into(), 12.into()]),
            op("q", vec![]),
            op("Tf", vec!["F1".into(), 12.into()]),
            op("BT", vec![]),
            show("abc"),
            op("ET", vec![]),
            op("Q", vec![]),
            op("BT", vec![]),
            show("abc"),
            op("ET", vec![]),
            op("Q", vec![]),
            op("BT", vec![]),
            show("abc"),
            op("ET", vec![]),
            op("Q", vec![]),
            op("BT", vec![]),
            show("cab"),
            op("ET", vec![]),
        ])
        .extract_text(&[1])
        .unwrap();
        assert_eq!(text, "abc\nxyz\nabc\ncab\n");
    }

    /// The font size and the leading are restored with the font, so the lines after a heading
    /// in a saved state are still told apart by their own size and leading.
    #[test]
    fn extract_text_restores_the_font_size_and_leading_at_the_end_of_a_saved_state() {
        let text = extract_text_of_operations(vec![
            op("Tf", vec!["F1".into(), 12.into()]),
            op("TL", vec![14.into()]),
            op("q", vec![]),
            op("Tf", vec!["F1".into(), 48.into()]),
            op("TL", vec![58.into()]),
            op("BT", vec![]),
            op("Td", vec![50.into(), 760.into()]),
            show("Heading"),
            op("ET", vec![]),
            op("Q", vec![]),
            op("BT", vec![]),
            op("Td", vec![50.into(), 700.into()]),
            show("one"),
            op("Td", vec![0.into(), (-14).into()]),
            show("two"),
            op("T*", vec![]),
            show("three"),
            op(
                "Tm",
                vec![1.into(), 0.into(), 0.into(), 1.into(), 90.into(), 672.into()],
            ),
            show(" four"),
            op("ET", vec![]),
        ]);
        assert_eq!(text, "Heading\none\ntwo\nthree four\n");
    }

    /// Both replace methods read and write the text after a `Q` with the restored font, and
    /// keep the font at a `Q` without a `q`.
    #[test]
    fn replace_text_restores_the_font_at_the_end_of_a_saved_state() {
        let operations = vec![
            op("Tf", vec!["F1".into(), 12.into()]),
            op("q", vec![]),
            op("Tf", vec!["F2".into(), 12.into()]),
            op("BT", vec![]),
            show("abc"),
            op("ET", vec![]),
            op("Q", vec![]),
            op("Q", vec![]),
            op("BT", vec![]),
            show("abc"),
            op("ET", vec![]),
        ];

        let mut doc = doc_with_two_fonts(operations.clone());
        doc.replace_text(1, "abc", "bca", None).unwrap();
        assert_eq!(doc.extract_text(&[1]).unwrap(), "xyz\nbca\n");

        let mut doc = doc_with_two_fonts(operations);
        assert_eq!(doc.replace_partial_text(1, "bc", "cb", None).unwrap(), 1);
        assert_eq!(doc.extract_text(&[1]).unwrap(), "xyz\nacb\n");
    }

    /// A TJ word gap written as a real number breaks words like an integer one does.
    #[test]
    fn extract_text_reads_real_tj_adjustments_as_word_breaks() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new(
                "TJ",
                vec![Object::Array(vec![
                    Object::string_literal("Hello"),
                    Object::Real(-250.5),
                    Object::string_literal("World"),
                    Object::Real(-12.5),
                    Object::string_literal("s"),
                ])],
            ),
            Operation::new("ET", vec![]),
        ]);

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Hello Worlds");
    }
    /// A Type0 font with a predefined legacy CJK CMap and no ToUnicode CMap shows the
    /// charset's text, here Korean in the UHC (cp949) codes of `/KSCms-UHC-H`.
    #[test]
    fn extract_text_decodes_a_legacy_cjk_predefined_cmap() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let mut doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal(&[0xC7u8, 0xD1, 0xB1, 0xDB][..])]),
            Operation::new("ET", vec![]),
        ]);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Subtype", "Type0");
        font.set("BaseFont", "HYGoThic-Medium");
        font.set("Encoding", "KSCms-UHC-H");

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "한글");
    }

    /// A simple font whose `/Encoding` (or `/BaseEncoding`) names no known encoding, such as
    /// `/NULL` in pdf.js's `bug859204.pdf`, is read with StandardEncoding instead of failing.
    #[test]
    fn extract_text_reads_a_simple_font_with_an_unknown_encoding_name() {
        use crate::{Dictionary, Object};

        let mut doc = doc_with_simple_font(b"Hello", None);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Subtype", "Type1");
        font.set("Encoding", "NULL");
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Hello");

        let mut encoding = Dictionary::new();
        encoding.set("BaseEncoding", "NULL");
        encoding.set("Differences", vec![72.into(), Object::Name(b"J".to_vec())]);
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Encoding", encoding);
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Jello");
    }

    /// A name in `/Differences` with no known character, such as `.notdef`, does not discard
    /// the rest of the encoding, and a `uniXXXX` name is the character with that code.
    #[test]
    fn extract_text_reads_differences_with_unknown_and_uni_glyph_names() {
        use crate::Object;

        let mut doc = doc_with_simple_font(b"\x01\x02 caf\xE9", None);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set(
            "Encoding",
            dictionary! {
                "BaseEncoding" => "WinAnsiEncoding",
                "Differences" => vec![0.into(), ".notdef".into(), "uni0048".into(), "i".into()],
            },
        );

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Hi caf\u{e9}");
    }

    /// A font dictionary without `/Type` (as some form producers write them) is still read
    /// as a font, while a dictionary that names another type is not.
    #[test]
    fn extract_text_reads_a_font_dictionary_without_type() {
        let mut doc = doc_with_simple_font(b"Hello", None);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc
            .get_object_mut(font_id)
            .and_then(crate::Object::as_dict_mut)
            .unwrap();
        font.remove(b"Type");

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "Hello");

        doc.get_object_mut(font_id)
            .and_then(crate::Object::as_dict_mut)
            .unwrap()
            .set("Type", "XObject");
        let font = doc.get_object(font_id).and_then(crate::Object::as_dict).unwrap();
        assert!(matches!(
            font.get_font_encoding(&doc),
            Err(crate::Error::DictType { expected: "Font", .. })
        ));
    }

    /// A `Tf` without operands (here a page whose `1e2 Tf` the parser reads as an `e2`
    /// operator and an empty `Tf`) yields an `Err` chunk instead of failing the whole page,
    /// as a `Tf` whose operand has the wrong type already does.
    #[test]
    fn extract_text_chunks_keeps_the_page_text_around_a_tf_without_operands() {
        use crate::Object;
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;

        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal("before")]),
            Operation::new("ET", vec![]),
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![]),
            Operation::new("Tj", vec![Object::string_literal("unknown-font")]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal("after")]),
            Operation::new("ET", vec![]),
        ]);

        let chunks = doc.extract_text_chunks(&[1]);
        let text: String = chunks.iter().filter_map(|chunk| chunk.as_ref().ok()).cloned().collect();
        assert_eq!(text.split_whitespace().collect::<Vec<_>>(), ["before", "after"]);
        assert_eq!(
            chunks
                .iter()
                .filter(
                    |chunk| matches!(chunk, Err(crate::Error::Syntax(message)) if message == "missing font operand")
                )
                .count(),
            1,
            "{chunks:?}"
        );
    }

    /// A ToUnicode CMap with one codespace range and the given `bfchar` lines.
    fn to_unicode_cmap(codespace: &str, bfchar: &[&str]) -> Vec<u8> {
        format!(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
             /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
             1 begincodespacerange\n{codespace}\nendcodespacerange\n\
             {} beginbfchar\n{}\nendbfchar\n\
             endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
            bfchar.len(),
            bfchar.join("\n")
        )
        .into_bytes()
    }

    /// A one-page document that shows `shown` with a TrueType font whose `/Encoding` is
    /// `/WinAnsiEncoding` and whose `/ToUnicode` stream (if any) has the given content.
    fn doc_with_simple_font(shown: &[u8], to_unicode: Option<Vec<u8>>) -> crate::Document {
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;
        use crate::{Dictionary, Object, Stream};

        let mut doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal(shown)]),
            Operation::new("ET", vec![]),
        ]);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let to_unicode_id = to_unicode.map(|content| doc.add_object(Stream::new(Dictionary::new(), content)));
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Subtype", "TrueType");
        font.set("BaseFont", "Arial");
        font.set("Encoding", "WinAnsiEncoding");
        if let Some(id) = to_unicode_id {
            font.set("ToUnicode", id);
        }
        doc
    }

    /// A page that shows `shown` in a font with the given `/Encoding` and embedded Type 1 `program`.
    fn doc_with_type1_font(shown: &[u8], encoding: Option<crate::Object>, program: crate::Stream) -> crate::Document {
        let mut doc = doc_with_simple_font(shown, None);
        let program = doc.add_object(program);
        let descriptor = doc.add_object(dictionary! { "Type" => "FontDescriptor", "FontFile" => program });
        let mut dictionaries = doc.objects.values_mut().filter_map(|object| object.as_dict_mut().ok());
        let font = dictionaries.find(|dict| dict.has_type(b"Font")).unwrap();
        font.set("FontDescriptor", descriptor);
        font.remove(b"Encoding");
        if let Some(encoding) = encoding {
            font.set("Encoding", encoding);
        }
        doc
    }

    /// ISO 32000-1, Tables 111 and 114: an embedded Type 1 font that names no encoding, or no base
    /// for its `/Differences`, has the encoding in its font program. TeX fonts have ligatures there.
    #[test]
    fn extract_text_reads_the_encoding_of_an_embedded_type1_font() {
        use crate::{Object, Stream};

        // Most encodings end in the first 2 KB of the program, but not all.
        for comment in [100, 3000] {
            let mut program = format!(
                "%!PS-AdobeFont-1.0: CMR10\n%{}\n/Encoding 256 array\n0 1 255 {{1 index exch /.notdef put}} for\n\
                dup 12 /fi put\ndup 124 /emdash put\nreadonly def\ncurrentfile eexec\n",
                " ".repeat(comment)
            )
            .into_bytes();
            program.extend([0xAA; 100_000]);
            let mut program = Stream::new(dictionary! {}, program);
            program.compress().unwrap();

            for (encoding, text) in [
                (Some(Object::from("WinAnsiEncoding")), "rst|A"),
                (None, "\u{FB01}rst\u{2014}A"),
                (
                    Some(dictionary! { "Differences" => vec![65.into(), "B".into()] }.into()),
                    "\u{FB01}rst\u{2014}B",
                ),
            ] {
                let doc = doc_with_type1_font(b"\x0Crst|A", encoding, program.clone());
                assert_eq!(doc.extract_text(&[1]).unwrap().trim(), text);
                // The limit is less than the size of the font program, which is not needed in full.
                assert_eq!(doc.extract_text_with_limit(&[1], 4096).unwrap().trim(), text);
            }
        }
    }

    /// An embedded Type 1 font that uses StandardEncoding, or that cannot be decoded, changes nothing.
    #[test]
    fn embedded_type1_font_without_its_own_encoding_is_ignored() {
        use crate::{Encoding, Stream};

        let standard = Stream::new(dictionary! {}, b"/Encoding StandardEncoding def\n".to_vec());
        let doc = doc_with_type1_font(b"A", None, standard);
        let mut dictionaries = doc.objects.values().filter_map(|object| object.as_dict().ok());
        let font = dictionaries.find(|dict| dict.has_type(b"Font")).unwrap();
        assert!(matches!(font.get_font_encoding(&doc), Ok(Encoding::OneByteEncoding(_))));

        let unknown = Stream::new(dictionary! { "Filter" => "Unknown" }, vec![]);
        let encoding = dictionary! { "Differences" => vec![65.into(), "B".into()] };
        let doc = doc_with_type1_font(b"A", Some(encoding.into()), unknown);
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "B");
    }

    /// A font program with an unusual filter is decoded in full, so a bomb in it is rejected like
    /// one in a `/ToUnicode` CMap.
    #[test]
    fn extract_text_with_limit_rejects_type1_font_bomb() {
        use crate::{DecompressError, Error, Stream};

        // Each two bytes decode to 128 zeros, which gives 8 MiB.
        let bomb = [0x81, 0].repeat(BOMB_MIB / 16);
        let program = Stream::new(dictionary! { "Filter" => "RunLengthDecode" }, bomb);
        let doc = doc_with_type1_font(b"A", None, program);

        match doc.extract_text_with_limit(&[1], 4 * BOMB_MIB).map(|s| s.len()) {
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) => {
                assert_eq!(limit, 4 * BOMB_MIB);
            }
            other => panic!("expected MemoryLimitExceeded from Type 1 font bomb, got {other:?}"),
        }
    }

    /// ISO 32000-1 §9.10.2 — `/ToUnicode` is the first method for mapping a code to
    /// Unicode, so it wins over `/Encoding`. A code the CMap leaves out still comes
    /// from `/Encoding`.
    #[test]
    fn extract_text_prefers_tounicode_over_encoding() {
        let cmap = to_unicode_cmap("<00> <FF>", &["<41> <3042>"]);
        let doc = doc_with_simple_font(b"AB", Some(cmap));

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "\u{3042}B");
    }

    /// A simple font's codes are one byte each, even when its ToUnicode CMap is written
    /// with a two-byte codespace and two-byte keys, as many producers do.
    #[test]
    fn extract_text_reads_simple_font_tounicode_with_two_byte_codespace() {
        let cmap = to_unicode_cmap("<0000> <FFFF>", &["<0041> <0391>", "<42> <0392>"]);
        let doc = doc_with_simple_font(b"AB", Some(cmap));

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "\u{0391}\u{0392}");
    }

    /// A code that the ToUnicode CMap gives no text reads as in a font without the CMap: through
    /// StandardEncoding when there is no `/Encoding`. Code 1 has no character there.
    #[test]
    fn extract_text_reads_codes_that_the_tounicode_leaves_out_without_encoding() {
        let cmap = to_unicode_cmap("<00> <FF>", &["<41> <3042>", "<42> <>"]);
        let mut doc = doc_with_simple_font(b"ABC\x01", Some(cmap));
        let mut dictionaries = doc.objects.values_mut().filter_map(|object| object.as_dict_mut().ok());
        let font = dictionaries.find(|dict| dict.has_type(b"Font")).unwrap();
        font.remove(b"Encoding").unwrap();

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "\u{3042}BC\u{fffd}");
    }

    /// A ToUnicode CMap that cannot be parsed falls back to `/Encoding`, not to
    /// StandardEncoding (where 0xE9 would be "Ø").
    #[test]
    fn extract_text_falls_back_to_encoding_when_tounicode_is_unparsable() {
        let broken = b"1 beginbfrange\n<05> <01> <0041>\nendbfrange\n".to_vec();
        assert!(crate::encodings::cmap::ToUnicodeCMap::parse(broken.clone()).is_err());
        let doc = doc_with_simple_font(b"caf\xE9", Some(broken));

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "caf\u{e9}");
    }

    /// Text replaced in a simple font that has a ToUnicode CMap is written back as
    /// one-byte codes, including for characters that only `/Encoding` maps.
    #[test]
    fn replace_text_writes_one_byte_codes_for_simple_font_with_tounicode() {
        let cmap = to_unicode_cmap("<0000> <FFFF>", &["<0041> <3042>"]);
        let mut doc = doc_with_simple_font(b"AB", Some(cmap));

        doc.replace_text(1, "\u{3042}B", "B\u{3042}", None).unwrap();

        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "B\u{3042}");
        let page_id = doc.page_iter().next().unwrap();
        let content = doc.get_and_decode_page_content(page_id).unwrap();
        let shown = content.operations.iter().find(|op| op.operator == "Tj").unwrap();
        assert_eq!(shown.operands[0].as_str().unwrap(), b"BA");
    }

    /// A decompression bomb in `/ToUnicode` still surfaces when the font also has
    /// `/Encoding`, now that `/ToUnicode` is read first.
    #[test]
    fn extract_text_with_limit_rejects_tounicode_bomb_in_font_with_encoding() {
        use crate::{DecompressError, Error, Object};

        let mut doc = doc_with_tounicode_font_bomb(32 * BOMB_MIB);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Encoding", "WinAnsiEncoding");

        match doc.extract_text_with_limit(&[1], 4 * BOMB_MIB).map(|s| s.len()) {
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { limit })) => {
                assert_eq!(limit, 4 * BOMB_MIB);
            }
            other => panic!("expected MemoryLimitExceeded from ToUnicode font bomb, got {other:?}"),
        }
    }

    /// A one-page document that shows the two-byte codes `<0001><0002>` with a Type 0
    /// font whose `/Encoding` is made by `encoding` and whose ToUnicode CMap maps codes
    /// 1, 2 and 3 to "한", "글" and "A".
    fn doc_with_type0_font(encoding: &dyn Fn(&mut crate::Document) -> crate::Object) -> crate::Document {
        use crate::content::Operation;
        use crate::creator::tests::create_document_with_operations;
        use crate::{Dictionary, Object, Stream, StringFormat};

        let mut doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![100.into(), 700.into()]),
            Operation::new(
                "Tj",
                vec![Object::String(vec![0x00, 0x01, 0x00, 0x02], StringFormat::Hexadecimal)],
            ),
            Operation::new("ET", vec![]),
        ]);
        let font_id = doc
            .objects
            .iter()
            .find(|(_, obj)| obj.as_dict().map(|d| d.has_type(b"Font")).unwrap_or(false))
            .map(|(id, _)| *id)
            .expect("font object exists");
        let cmap = to_unicode_cmap("<0000> <FFFF>", &["<0001> <D55C>", "<0002> <AE00>", "<0003> <0041>"]);
        let to_unicode_id = doc.add_object(Stream::new(Dictionary::new(), cmap));
        let encoding = encoding(&mut doc);
        let font = doc.get_object_mut(font_id).and_then(Object::as_dict_mut).unwrap();
        font.set("Subtype", "Type0");
        font.set("BaseFont", "NotoSansCJK-Regular");
        font.set("Encoding", encoding);
        font.set("ToUnicode", to_unicode_id);
        doc
    }

    /// The bytes of the first `Tj` string on page 1.
    fn shown_bytes(doc: &crate::Document) -> Vec<u8> {
        let page_id = doc.page_iter().next().unwrap();
        let content = doc.get_and_decode_page_content(page_id).unwrap();
        let shown = content.operations.iter().find(|op| op.operator == "Tj").unwrap();
        shown.operands[0].as_str().unwrap().to_vec()
    }

    /// Text replaced in a Type 0 font is written as the two-byte codes of its ToUnicode
    /// CMap, without a byte order mark, and reads back as the replacement.
    fn assert_type0_replacement_uses_tounicode_codes(encoding: &dyn Fn(&mut crate::Document) -> crate::Object) {
        let mut doc = doc_with_type0_font(encoding);
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "한글");

        doc.replace_text(1, "한글", "글A한", None).unwrap();
        assert_eq!(shown_bytes(&doc), [0x00, 0x02, 0x00, 0x03, 0x00, 0x01]);
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "글A한");

        let mut doc = doc_with_type0_font(encoding);
        assert_eq!(doc.replace_partial_text(1, "한", "A글", None).unwrap(), 1);
        assert_eq!(shown_bytes(&doc), [0x00, 0x03, 0x00, 0x02, 0x00, 0x02]);
        assert_eq!(doc.extract_text(&[1]).unwrap().trim(), "A글글");
    }

    #[test]
    fn replace_text_writes_tounicode_codes_for_type0_font_with_predefined_cmap() {
        for name in ["UniKS-UCS2-H", "UniGB-UCS2-H"] {
            assert_type0_replacement_uses_tounicode_codes(&|_| crate::Object::Name(name.into()));
        }
    }

    #[test]
    fn replace_text_writes_tounicode_codes_for_type0_font_with_embedded_cmap() {
        use crate::{Object, Stream};

        let cmap = b"/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
            /CMapName /Custom-H def\n/CMapType 1 def\n\
            1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
            1 begincidrange\n<0000> <FFFF> 0\nendcidrange\n\
            endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n";
        assert_type0_replacement_uses_tounicode_codes(&|doc| {
            let stream = Stream::new(
                dictionary! { "Type" => "CMap", "CMapName" => "Custom-H" },
                cmap.to_vec(),
            );
            Object::Reference(doc.add_object(stream))
        });
    }

    fn text_object(text: &str) -> Vec<crate::content::Operation> {
        vec![op("BT", vec![]), show(text), op("ET", vec![])]
    }

    fn page_drawing(names: &[&str]) -> Vec<crate::content::Operation> {
        let mut operations = vec![op("Tf", vec!["F1".into(), 12.into()])];
        operations.extend(text_object("page"));
        operations.extend(names.iter().map(|&name| op("Do", vec![name.into()])));
        operations
    }

    /// Add a form XObject to `doc` that shows `operations` and has `resources`.
    fn add_form(
        doc: &mut crate::Document, operations: Vec<crate::content::Operation>, resources: Option<crate::Dictionary>,
    ) -> crate::ObjectId {
        let mut dict = dictionary! { "Type" => "XObject", "Subtype" => "Form" };
        if let Some(resources) = resources {
            dict.set("Resources", resources);
        }
        let content = crate::content::Content { operations }.encode().unwrap();
        doc.add_object(crate::Stream::new(dict, content))
    }

    fn add_to_page(doc: &mut crate::Document, name: &str, form: crate::ObjectId) {
        let page_id = doc.page_iter().next().unwrap();
        doc.add_xobject(page_id, name, form).unwrap();
    }

    /// PDF 32000-1 §8.10: the text of a form is part of the page. A form reads its own
    /// resources, where `F1` can be another font, and one without `/Resources` reads those of
    /// the stream that draws it.
    #[test]
    fn extract_text_reads_form_xobjects() {
        let mut doc = crate::creator::tests::create_document_with_operations(page_drawing(&["A", "B"]));
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
            "Encoding" => dictionary! {
                "Differences" => vec![97.into(), "x".into(), "y".into(), "z".into()],
            },
        });
        let inner = add_form(&mut doc, text_object("inner"), None);
        let mut own = vec![op("Tf", vec!["F1".into(), 12.into()])];
        own.extend(text_object("abc"));
        let resources = dictionary! { "Font" => dictionary! { "F1" => font } };
        let own = add_form(&mut doc, own, Some(resources));
        let mut inherited = text_object("inherited");
        inherited.push(op("Do", vec!["Inner".into()]));
        let inherited = add_form(&mut doc, inherited, None);
        add_to_page(&mut doc, "A", own);
        add_to_page(&mut doc, "B", inherited);
        add_to_page(&mut doc, "Inner", inner);

        assert_eq!(doc.extract_text(&[1]).unwrap(), "page\nxyz\ninherited\ninner\n");
    }

    #[test]
    fn extract_text_follows_form_xobjects_to_a_limited_depth_without_cycles() {
        let mut doc = crate::creator::tests::create_document_with_operations(page_drawing(&["Loop", "Deep"]));
        let looping = doc.new_object_id();
        let mut operations = text_object("once");
        operations.push(op("Do", vec!["Loop".into()]));
        let content = crate::content::Content { operations }.encode().unwrap();
        let dict = dictionary! { "Type" => "XObject", "Subtype" => "Form" };
        doc.objects.insert(looping, crate::Stream::new(dict, content).into());

        let mut next = None;
        for level in (0..super::MAX_FORM_DEPTH + 8).rev() {
            let mut operations = text_object(&level.to_string());
            operations.push(op("Do", vec!["Next".into()]));
            let resources = next.map(|next: crate::ObjectId| {
                dictionary! { "XObject" => dictionary! { "Next" => next } }
            });
            next = Some(add_form(&mut doc, operations, resources));
        }
        add_to_page(&mut doc, "Loop", looping);
        add_to_page(&mut doc, "Deep", next.unwrap());

        let levels: String = (0..super::MAX_FORM_DEPTH).map(|level| format!("{level}\n")).collect();
        assert_eq!(doc.extract_text(&[1]).unwrap(), format!("page\nonce\n{levels}"));
    }

    /// Every draw of a form with text counts against the limit of the page, so that forms
    /// that draw each other cannot make the work grow without end. A form that only draws
    /// graphics, such as a logo, counts once.
    #[test]
    fn extract_text_counts_form_xobjects_against_the_limit() {
        let mut doc = crate::creator::tests::create_document_with_operations(page_drawing(&["A"; 10]));
        let form = add_form(&mut doc, text_object(&"x".repeat(1000)), None);
        add_to_page(&mut doc, "A", form);
        let mut drawing_graphics = crate::creator::tests::create_document_with_operations(page_drawing(&["G"; 10]));
        let lines = vec![op("m", vec![0.into(), 0.into()]); 500];
        let graphics = add_form(&mut drawing_graphics, lines, None);
        add_to_page(&mut drawing_graphics, "G", graphics);

        assert_eq!(drawing_graphics.extract_text_with_limit(&[1], 5000).unwrap(), "page\n");
        assert_eq!(doc.extract_text_with_limit(&[1], 20_000).unwrap().len(), 5 + 10 * 1001);
        for limit in [500, 5000] {
            let error = doc.extract_text_with_limit(&[1], limit).unwrap_err();
            assert!(
                matches!(
                    error,
                    crate::Error::Decompress(crate::DecompressError::MemoryLimitExceeded { limit: l }) if l == limit
                ),
                "{error}"
            );
        }
    }

    /// A form that cannot be read, or a bad operand in one, must not lose the text that the
    /// page has without it.
    #[test]
    fn extract_text_skips_what_it_cannot_read_in_a_form_xobject() {
        let mut doc = crate::creator::tests::create_document_with_operations(page_drawing(&["A", "B", "A"]));
        let dict = dictionary! { "Type" => "XObject", "Subtype" => "Form", "Filter" => "DCTDecode" };
        let unreadable = doc.add_object(crate::Stream::new(dict, b"not a jpeg".to_vec()));
        let mut operations = vec![op("Tf", vec![])];
        operations.extend(text_object("lost"));
        let bad_operand = add_form(&mut doc, operations, None);
        add_to_page(&mut doc, "A", unreadable);
        add_to_page(&mut doc, "B", bad_operand);

        // The `ET` of the form with the bad operand still ends a line.
        assert_eq!(doc.extract_text(&[1]).unwrap(), "page\n\n");
    }
}

#[cfg(test)]
mod encode_equivalence_tests {
    use super::encode;
    use crate::encodings::Encoding;

    /// The single-character path must encode one character exactly as the
    /// whole-string path did, and the empty string must keep its fallback.
    #[test]
    fn encode_handles_empty_single_and_multi_character() {
        let encoding = Encoding::SimpleEncoding(b"WinAnsiEncoding");

        assert_eq!(encode(&encoding, "A", "?"), vec![b'A']);
        assert_eq!(encode(&encoding, "AB", "?"), vec![b'A', b'B']);
        // An unmappable character falls back per character.
        assert_eq!(encode(&encoding, "A\u{1F600}B", "?"), vec![b'A', b'?', b'B']);
        // The empty string yields no bytes of its own.
        assert_eq!(encode(&encoding, "", "?"), vec![b'?']);
    }
}

#[cfg(all(test, not(feature = "async")))]
mod line_break_chunk_tests {
    use crate::Object;
    use crate::content::Operation;
    use crate::creator::tests::create_document_with_operations;

    #[test]
    fn line_break_operators_after_a_tf_flush_do_not_put_newlines_at_chunk_start() {
        let show = |text: &str| Operation::new("Tj", vec![Object::string_literal(text)]);
        let sequences = [
            ("T*", vec![Operation::new("T*", vec![]), show("second")]),
            ("'", vec![Operation::new("'", vec![Object::string_literal("second")])]),
            (
                "\"",
                vec![Operation::new(
                    "\"",
                    vec![0.into(), 0.into(), Object::string_literal("second")],
                )],
            ),
        ];

        for (name, line_break) in sequences {
            let mut operations = vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                show("first"),
                Operation::new("Tf", vec!["F1".into(), 14.into()]),
            ];
            operations.extend(line_break);
            operations.push(Operation::new("ET", vec![]));

            let doc = create_document_with_operations(operations);
            let chunks = doc.extract_text_chunks(&[1]);
            let strings: Vec<&str> = chunks
                .iter()
                .filter_map(|chunk| chunk.as_ref().ok())
                .map(String::as_str)
                .collect();
            assert!(
                strings.iter().all(|chunk| !chunk.starts_with('\n')),
                "{name}: {chunks:?}"
            );
            assert!(strings.join("").contains("first\nsecond"), "{name}: {chunks:?}");
        }

        // A leading T* before any text must not produce a blank line before the first word.
        let doc = create_document_with_operations(vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("T*", vec![]),
            show("start"),
            Operation::new("ET", vec![]),
        ]);
        assert_eq!(doc.extract_text(&[1]).unwrap(), "start\n");
    }
}
