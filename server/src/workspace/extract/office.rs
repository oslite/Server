use super::xml::{attribute, decode, events, Event};

pub fn document_text(xml: &str) -> String {
    let mut out = String::new();
    let mut in_text = false;
    let mut tab_stops = 0usize;
    let mut cells = 0usize;
    for event in events(xml) {
        match event {
            Event::Open { name, empty, .. } => match name {
                "w:t" if !empty => in_text = true,
                "w:tabs" if !empty => tab_stops += 1,
                "w:tc" if !empty => cells += 1,
                "w:tab" if tab_stops == 0 => out.push('\t'),
                "w:br" | "w:cr" => out.push(if cells > 0 { ' ' } else { '\n' }),
                _ => {}
            },
            Event::Close(name) => match name {
                "w:t" => in_text = false,
                "w:tabs" => tab_stops = tab_stops.saturating_sub(1),
                "w:p" => out.push(if cells > 0 { ' ' } else { '\n' }),
                "w:tc" => {
                    cells = cells.saturating_sub(1);
                    out.truncate(out.trim_end_matches(' ').len());
                    out.push('\t');
                }
                "w:tr" => {
                    out.truncate(out.trim_end_matches('\t').len());
                    out.push('\n');
                }
                _ => {}
            },
            Event::Text(text) if in_text => decode(text, &mut out),
            Event::Text(_) => {}
        }
    }
    tidy(&out)
}

pub fn slide_text(xml: &str) -> String {
    let mut out = String::new();
    let mut in_text = false;
    for event in events(xml) {
        match event {
            Event::Open {
                name: "a:t",
                empty: false,
                ..
            } => in_text = true,
            Event::Open { name: "a:br", .. } => out.push('\n'),
            Event::Close("a:t") => in_text = false,
            Event::Close("a:p") => out.push('\n'),
            Event::Text(text) if in_text => decode(text, &mut out),
            _ => {}
        }
    }
    tidy(&out)
}

pub fn shared_strings(xml: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut current = String::new();
    let mut in_item = false;
    let mut in_text = false;
    let mut phonetic = false;
    for event in events(xml) {
        match event {
            Event::Open {
                name: "si", empty, ..
            } => {
                current.clear();
                if empty {
                    strings.push(String::new());
                } else {
                    in_item = true;
                }
            }
            Event::Close("si") => {
                strings.push(std::mem::take(&mut current));
                in_item = false;
            }
            Event::Open {
                name: "rPh",
                empty: false,
                ..
            } => phonetic = true,
            Event::Close("rPh") => phonetic = false,
            Event::Open {
                name: "t",
                empty: false,
                ..
            } if in_item && !phonetic => in_text = true,
            Event::Close("t") => in_text = false,
            Event::Text(text) if in_text => decode(text, &mut current),
            _ => {}
        }
    }
    strings
}

pub fn sheet_text(xml: &str, shared: &[String]) -> String {
    let mut rows: Vec<String> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut cell_kind = String::new();
    let mut in_value = false;
    for event in events(xml) {
        match event {
            Event::Open {
                name: "row", empty, ..
            } => {
                row.clear();
                if empty {
                    rows.push(String::new());
                }
            }
            Event::Close("row") => {
                rows.push(std::mem::take(&mut row).join("\t").trim_end().to_string())
            }
            Event::Open {
                name: "c",
                attributes,
                empty,
            } => {
                cell.clear();
                cell_kind = attribute(attributes, "t").unwrap_or_default().to_string();
                if empty {
                    row.push(String::new());
                }
            }
            Event::Close("c") => {
                let value = if cell_kind == "s" {
                    cell.trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| shared.get(index))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    std::mem::take(&mut cell)
                };
                row.push(value.replace(['\t', '\n'], " "));
            }
            Event::Open {
                name: "v" | "t",
                empty: false,
                ..
            } => in_value = true,
            Event::Close("v" | "t") => in_value = false,
            Event::Text(text) if in_value => decode(text, &mut cell),
            _ => {}
        }
    }
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows.join("\n")
}

pub fn sheet_names(workbook_xml: &str) -> Vec<String> {
    events(workbook_xml)
        .filter_map(|event| match event {
            Event::Open {
                name: "sheet",
                attributes,
                ..
            } => attribute(attributes, "name").map(|name| {
                let mut decoded = String::new();
                decode(name, &mut decoded);
                decoded
            }),
            _ => None,
        })
        .collect()
}

pub fn part_number(path: &str, prefix: &str) -> Option<u32> {
    path.strip_prefix(prefix)?
        .strip_suffix(".xml")?
        .parse()
        .ok()
}

fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_lines = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_word_paragraphs_tabs_and_tables() {
        let xml = r#"<w:document><w:body>
            <w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
              <w:r><w:t>Hello</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve">world &amp; co</w:t></w:r></w:p>
            <w:p></w:p><w:p></w:p><w:p></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            <w:p><w:r><w:t>Line</w:t><w:br/><w:t>two</w:t></w:r></w:p>
        </w:body></w:document>"#;
        assert_eq!(document_text(xml), "Hello\tworld & co\n\nA\tB\nLine\ntwo");
    }

    #[test]
    fn reads_slides() {
        let xml = r#"<p:sld><a:p><a:r><a:t>Title</a:t></a:r></a:p><a:p><a:r><a:t>Point &lt;1&gt;</a:t></a:r></a:p></p:sld>"#;
        assert_eq!(slide_text(xml), "Title\nPoint <1>");
    }

    #[test]
    fn reads_spreadsheets() {
        let shared = shared_strings(
            r#"<sst><si><t>Name</t></si><si><r><t>Ali</t></r><r><t>ce</t></r><rPh><t>x</t></rPh></si><si/></sst>"#,
        );
        assert_eq!(shared, ["Name", "Alice", ""]);
        let sheet = r#"<worksheet><sheetData>
            <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>Age</t></is></c></row>
            <row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2"><v>42</v></c></row>
        </sheetData></worksheet>"#;
        assert_eq!(sheet_text(sheet, &shared), "Name\tAge\nAlice\t42");
        assert_eq!(
            sheet_names(r#"<sheets><sheet name="Q1 &amp; Q2" sheetId="1"/></sheets>"#),
            ["Q1 & Q2"]
        );
        assert_eq!(
            part_number("xl/worksheets/sheet12.xml", "xl/worksheets/sheet"),
            Some(12)
        );
        assert_eq!(
            part_number("ppt/slides/slide3.xml.rels", "ppt/slides/slide"),
            None
        );
    }
}
