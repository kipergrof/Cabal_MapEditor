//! Generic `.scp` container: text lines, `[Name]<TAB>col...` header rows, tab-separated data rows.
//! Every byte is kept: lines are stored verbatim (without their line ending) with the ending next to them, so an
//! unedited file serialises back byte-identically. Cells are only split on demand; editing a cell re-joins that line.

/// One text line without its terminator, plus the terminator (`\r\n`, `\n` or empty for an unterminated last line).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    text: Vec<u8>,
    eol: Vec<u8>,
}

/// A `[Name]` block: header line, column names (the header's first cell is the name, the id column has no name) and
/// the line indices of its data rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub header: usize,
    /// Names of cells 1.. of the header row.
    pub columns: Vec<String>,
    /// Line index of each data row, in file order.
    pub rows: Vec<usize>,
}

impl Section {
    /// Index of a column within a data row (cell 0 is the row id).
    pub fn col(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name).map(|i| i + 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scp {
    lines: Vec<Line>,
    sections: Vec<Section>,
}

pub fn decode(b: &[u8]) -> String {
    let (s, _, _) = encoding_rs::EUC_KR.decode(b);
    s.into_owned()
}

fn is_header(text: &[u8]) -> bool {
    text.first() == Some(&b'[') && text.split(|b| *b == b'\t').next().map_or(false, |c| c.last() == Some(&b']'))
}

/// A data row: not blank, not a header, not a directive/comment line (`@NAME=1`, `#`, `;`, `//`).
fn is_row(text: &[u8]) -> bool {
    !(text.is_empty() || text[0] == b'[' || text[0] == b'@' || text[0] == b'#' || text[0] == b';' || text.starts_with(b"//"))
}

impl Scp {
    pub fn parse(bytes: &[u8]) -> Scp {
        let mut lines = Vec::new();
        let mut start = 0;
        while start < bytes.len() {
            let (end, next) = match bytes[start..].iter().position(|b| *b == b'\n') {
                Some(p) => (start + p, start + p + 1),
                None => (bytes.len(), bytes.len()),
            };
            let (text_end, eol_start) = if next > end && end > start && bytes[end - 1] == b'\r' { (end - 1, end - 1) } else { (end, end) };
            lines.push(Line { text: bytes[start..text_end].to_vec(), eol: bytes[eol_start..next].to_vec() });
            start = next;
        }
        let mut s = Scp { lines, sections: Vec::new() };
        s.reindex();
        s
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.lines.iter().map(|l| l.text.len() + l.eol.len()).sum());
        for l in &self.lines {
            out.extend_from_slice(&l.text);
            out.extend_from_slice(&l.eol);
        }
        out
    }

    fn reindex(&mut self) {
        let mut sections: Vec<Section> = Vec::new();
        for (i, l) in self.lines.iter().enumerate() {
            if is_header(&l.text) {
                let mut it = l.text.split(|b| *b == b'\t');
                let head = it.next().unwrap_or(&[]);
                let name = decode(&head[1..head.len() - 1]);
                sections.push(Section { name, header: i, columns: it.map(decode).collect(), rows: Vec::new() });
            } else if is_row(&l.text) {
                if let Some(s) = sections.last_mut() {
                    s.rows.push(i);
                }
            }
        }
        self.sections = sections;
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Cells of a line (split on tabs, raw bytes).
    pub fn cells(&self, line: usize) -> Vec<&[u8]> {
        self.lines[line].text.split(|b| *b == b'\t').collect()
    }

    pub fn cell(&self, line: usize, col: usize) -> &[u8] {
        self.lines[line].text.split(|b| *b == b'\t').nth(col).unwrap_or(&[])
    }

    /// Replaces one cell; a short row is padded with empty cells.
    pub fn set_cell(&mut self, line: usize, col: usize, value: &[u8]) {
        let mut cells: Vec<Vec<u8>> = self.lines[line].text.split(|b| *b == b'\t').map(|c| c.to_vec()).collect();
        if cells.len() <= col {
            cells.resize(col + 1, Vec::new());
        }
        cells[col] = value.to_vec();
        self.lines[line].text = cells.join(&b'\t');
    }

    fn eol_near(&self, line: usize) -> Vec<u8> {
        let nonempty = |l: &&Line| !l.eol.is_empty();
        self.lines[..=line.min(self.lines.len().saturating_sub(1))].iter().rev().find(nonempty).or_else(|| self.lines.iter().find(nonempty)).map_or(b"\r\n".to_vec(), |l| l.eol.clone())
    }

    /// Inserts a data row at `pos` within the section's rows (`pos == rows.len()` appends after the last row).
    pub fn insert_row(&mut self, section: &str, pos: usize, cells: &[Vec<u8>]) -> Result<usize, String> {
        let s = self.section(section).ok_or_else(|| format!("no section [{}]", section))?;
        let at = match s.rows.get(pos) {
            Some(l) => *l,
            None => s.rows.last().map_or(s.header + 1, |l| l + 1),
        };
        let text = cells.join(&b'\t');
        if at > 0 && self.lines[at - 1].eol.is_empty() {
            // the previous line was the unterminated last line: it gets a terminator, the new line takes over "no terminator"
            let e = self.eol_near(at - 1);
            self.lines[at - 1].eol = e;
            self.lines.insert(at, Line { text, eol: Vec::new() });
        } else {
            let eol = self.eol_near(at.saturating_sub(1));
            self.lines.insert(at, Line { text, eol });
        }
        self.reindex();
        Ok(at)
    }

    pub fn remove_line(&mut self, line: usize) {
        let removed = self.lines.remove(line);
        if removed.eol.is_empty() && line > 0 {
            // the file ended without a terminator: keep that property
            self.lines[line - 1].eol = Vec::new();
        }
        self.reindex();
    }
}
