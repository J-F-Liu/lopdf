use crate::encodings;

/// This struct represents the data of a font.
/// It contains information about the font's bounding box, ascent, descent, cap height, italic angle, and stemV.
/// Reference: https://opensource.adobe.com/dc-acrobat-sdk-docs/pdfstandards/pdfreference1.5_v6.pdf
#[derive(Debug, Clone)]
pub struct FontData {
    /// (Required) The PostScript name of the font. This should be the same as the value of BaseFont in the font or
    /// CIDFont dictionary that refers to this font descriptor.
    pub font_name: String,
    /// (Required) A collection of flags defining various characteristics of the font.
    pub flags: i64,
    /// (Required, except for Type 3 fonts) A rectangle (see Section 3.8.4, “Rectangles”), expressed in the glyph
    /// coordinate system, specifying the font bounding box. This is the smallest rectangle enclosing the shape that
    /// would result if all of the glyphs of the font were placed with their origins coincident and then filled.
    /// Format as: (x_min, y_min, x_max, y_max).
    pub font_bbox: (i64, i64, i64, i64),
    /// (Required) The angle, expressed in degrees counterclockwise from the vertical, of the dominant vertical strokes
    /// of the font. (For example, the 9-o’clock position is 90 degrees, and the 3-o’clock position is –90 degrees.)
    /// The value is negative for fonts that slope to the right, as almost all italic fonts do.
    pub italic_angle: i64,
    /// (Required, except for Type 3 fonts) The maximum height above the baseline reached by glyphs in this font,
    /// excluding the height of glyphs for accentedc haracters.
    pub ascent: i64,
    /// (Required, except for Type 3 fonts) The maximum depth below the baseline reached by glyphs in this font. The
    /// value is a negative number.
    pub descent: i64,
    /// (Required for fonts that have Latin characters, except for Type 3 fonts) The vertical coordinate of the top of
    /// flat capital letters, measured from the baseline.
    pub cap_height: i64,
    /// (Required, except for Type 3 fonts) The thickness, measured horizontally, of the dominant vertical stems of
    /// glyphs in the font.
    pub stem_v: i64,
    /// (Required) The name of a predefined CMap, or a stream containing a CMap program, that maps character codes to
    /// font numbers and CIDs. If the descendant is a Type 2 CIDFont whose associated TrueType font program is not
    /// embedded in the PDF file, the Encoding entry must be a predefined CMap name Read more (page 422): https://opensource.adobe.com/dc-acrobat-sdk-docs/pdfstandards/pdfreference1.5_v6.pdf
    pub encoding: String,
    /// (Required except for the standard 14 fonts) The first character code defined in
    /// the font’s Widths array.
    pub first_char: Option<i64>,
    /// (Required except for the standard 14 fonts) The last character code defined in
    /// the font’s Widths array.
    pub last_char: Option<i64>,
    /// (Required except for the standard 14 fonts; indirect reference preferred) An ar-
    /// ray of (LastChar − FirstChar + 1) widths, each element being the glyph width
    /// for the character code that equals FirstChar plus the array index. For charac-
    /// ter codes outside the range FirstChar to LastChar, the value of MissingWidth
    /// from the FontDescriptor entry for this font is used. The glyph widths are
    /// measured in units in which 1000 units corresponds to 1 unit in text space.
    /// These widths must be consistent with the actual widths given in the font pro-
    /// gram itself. (See implementation note 53 in Appendix H.) For more informa-
    /// tion on glyph widths and other glyph metrics, see Section 5.1.3, “Glyph
    /// Positioning and Metrics.”
    ///
    /// `Document::add_font` reads the widths from the font if `first_char`, `last_char` and
    /// `widths` are all `None`.
    pub widths: Option<Vec<i64>>,
    /// Size of the font data in bytes.
    /// This is used to set the `Length1` key in the font stream dictionary.
    font: Vec<u8>,
}

/// This struct is used to store font metadata extracted from a TrueType Fonts (TTF) file.
/// # Examples
///
/// ```no_run
/// // Read a TrueType Fonts (TTF) file.
/// let font_file = std::fs::read("./SomeFont.ttf").unwrap();
///
/// // Create a new FontData instance.
/// let font_name = "SomeFont".to_string();
/// let font_data = lopdf::FontData::new(&font_file, font_name);
/// ```
///
/// Also provides methods to set various font properties such as bounding box, italic angle, ascent, descent, and stemV.
/// # Examples
///
/// ```no_run
/// let font_file = std::fs::read("./SomeFont.ttf").unwrap();
///
/// // Create a new FontData instance along custome value.
/// let font_data = lopdf::FontData::new(&font_file, "SomeFont".to_string())
///                     .set_stem_v(100)
///                     .set_italic_angle(10);
/// ```
impl FontData {
    /// Create a new `FontData` instance by parsing the provided TTF file.
    /// The TTF file is expected to be in bytes.
    /// For untrusted or possibly invalid font bytes, prefer [`Self::try_new`].
    ///
    /// # Panics
    ///
    /// Panics if `font_file` is not a font that can be parsed.
    pub fn new(font_file: &[u8], font_name: String) -> Self {
        Self::try_new(font_file, font_name).expect("Failed to parse font file")
    }

    /// Parse `font_file` into `FontData`, returning an error instead of panicking when the
    /// font cannot be parsed.
    pub fn try_new(font_file: &[u8], font_name: String) -> crate::Result<Self> {
        use skrifa::MetadataProvider;
        use skrifa::instance::{LocationRef, Size};

        // Parse the TTF file using the skrifa crate
        let font = skrifa::FontRef::new(font_file)
            .map_err(|err| crate::Error::InvalidStream(format!("failed to parse font file: {err}")))?;

        // Extract font metadata: skrifa also exposes ascent, descent, cap height, italic angle, stemV.
        let metrics = font.metrics(Size::unscaled(), LocationRef::default());
        let font_bbox = metrics.bounds.unwrap_or_default();
        let ascent = metrics.ascent;
        let descent = metrics.descent;
        let cap_height = metrics.cap_height.unwrap_or(ascent);
        // The font descriptor is in glyph space, where 1000 units make one unit of text space,
        // while the font program measures in its own units per em.
        let scale = match metrics.units_per_em {
            0 => 1.0,
            units_per_em => 1000.0 / f64::from(units_per_em),
        };
        let to_glyph_space = |value: f32| (f64::from(value) * scale).round() as i64;
        let italic_angle = metrics.italic_angle;
        let flags = 1; // Default flags, can be modified later if needed

        // stemV is typically 13% of the font's bbox width.
        // Reference: https://stackoverflow.com/questions/35485179/stemv-value-of-the-truetype-font
        let bbox_width = font_bbox.x_max - font_bbox.x_min;
        let stem_v = (f64::from(bbox_width) * scale * 0.13).round() as i64;

        Ok(Self {
            font_name,
            flags,
            font_bbox: (
                to_glyph_space(font_bbox.x_min),
                to_glyph_space(font_bbox.y_min),
                to_glyph_space(font_bbox.x_max),
                to_glyph_space(font_bbox.y_max),
            ),
            italic_angle: italic_angle.round() as i64,
            ascent: to_glyph_space(ascent),
            descent: to_glyph_space(descent),
            cap_height: to_glyph_space(cap_height),
            stem_v,
            encoding: "WinAnsiEncoding".to_string(), // Default encoding, can be modified later if needed
            first_char: None,
            last_char: None,
            widths: None,
            font: font_file.to_vec(),
        })
    }

    pub fn set_flags(&mut self, flags: i64) -> &mut Self {
        self.flags = flags;
        self
    }

    pub fn set_font_bbox(&mut self, font_bbox: (i64, i64, i64, i64)) -> &mut Self {
        self.font_bbox = font_bbox;
        self
    }

    pub fn set_italic_angle(&mut self, italic_angle: i64) -> &mut Self {
        self.italic_angle = italic_angle;
        self
    }

    pub fn set_ascent(&mut self, ascent: i64) -> &mut Self {
        self.ascent = ascent;
        self
    }

    pub fn set_descent(&mut self, descent: i64) -> &mut Self {
        self.descent = descent;
        self
    }

    pub fn set_cap_height(&mut self, cap_height: i64) -> &mut Self {
        self.cap_height = cap_height;
        self
    }

    pub fn set_stem_v(&mut self, stem_v: i64) -> &mut Self {
        self.stem_v = stem_v;
        self
    }

    pub fn set_encoding(&mut self, encoding: String) -> &mut Self {
        self.encoding = encoding;
        self
    }

    pub fn set_first_char(&mut self, first_char: i64) -> &mut Self {
        self.first_char = Some(first_char);
        self
    }

    pub fn set_last_char(&mut self, last_char: i64) -> &mut Self {
        self.last_char = Some(last_char);
        self
    }

    pub fn set_widths(&mut self, widths: Vec<i64>) -> &mut Self {
        self.widths = Some(widths);
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.font.clone()
    }

    /// The widths of character codes 32 to 255 read from the font program, along with the first
    /// of those codes. `None` if `encoding` isn't a predefined simple encoding.
    pub(crate) fn widths_from_font(&self) -> Option<(i64, Vec<i64>)> {
        use skrifa::instance::{LocationRef, Size};
        use skrifa::{GlyphId, MetadataProvider};

        const FIRST_CHAR: usize = 32;

        let encoding = match self.encoding.as_str() {
            "WinAnsiEncoding" => &encodings::WIN_ANSI_ENCODING,
            "MacRomanEncoding" => &encodings::MAC_ROMAN_ENCODING,
            "StandardEncoding" => &encodings::STANDARD_ENCODING,
            _ => return None,
        };
        let font = skrifa::FontRef::new(&self.font).ok()?;
        let charmap = font.charmap();
        let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::default());
        let units_per_em = f64::from(font.metrics(Size::unscaled(), LocationRef::default()).units_per_em);
        if units_per_em == 0.0 {
            return None;
        }

        let widths = encoding[FIRST_CHAR..]
            .iter()
            .map(|glyph| {
                // Codes without a glyph are drawn as .notdef.
                let glyph_id = glyph
                    .and_then(|glyph| charmap.map(u32::from(glyph.utf16_code_unit())))
                    .unwrap_or(GlyphId::NOTDEF);
                let advance = metrics.advance_width(glyph_id).unwrap_or_default();
                (f64::from(advance) * 1000.0 / units_per_em).round() as i64
            })
            .collect();
        Some((FIRST_CHAR as i64, widths))
    }
}
