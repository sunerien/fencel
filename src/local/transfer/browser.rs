//! View positions never act as paths on either filesystem.
use super::*;

#[derive(Default)]
pub(super) struct Cursor {
    pub(super) hidden: bool,
    pub(super) directory: String,
    pub(super) scoped: bool,
    pub(super) change: Option<Change>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::local) enum Change {
    Unchanged,
    Changed,
    Missing,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn descendant(path: &str, base: &str) -> bool {
    path.strip_prefix(base)
        .is_some_and(|rest| rest.starts_with('/'))
}

impl Review {
    fn entries(&self) -> impl Iterator<Item = &Item> {
        self.rows
            .iter()
            .filter(|row| parent(&row.path) == self.cursor.directory)
    }

    fn selected(&self) -> Option<&Item> {
        self.entries().nth(self.index)
    }

    // Include directory records for every relative parent. A name prefix
    // alone must never include a similarly named sibling.
    pub(super) fn scope(&self) -> impl Iterator<Item = &Item> {
        let selected = self.selected();
        self.rows.iter().filter(move |row| {
            !self.cursor.scoped
                || selected.is_some_and(|item| {
                    row.path == item.path
                        || descendant(&row.path, &item.path)
                        || descendant(&item.path, &row.path)
                })
        })
    }

    fn directory_exists(&self, path: &str) -> bool {
        path.is_empty()
            || self
                .rows
                .iter()
                .any(|row| row.path == path && row.directory == Some(true))
    }

    pub(super) fn navigate(&mut self, op: Files) -> TransferResult<()> {
        if self.reply
            || self.conflict
            || (!self.import && self.grant.is_some())
            || self.cursor.scoped
        {
            return Err(Failure::Rejected);
        }
        match op {
            Files::Select { index, .. } if index < self.entries().count() => self.index = index,
            Files::Enter { .. } => {
                let folder = self
                    .selected()
                    .filter(|r| r.directory == Some(true))
                    .ok_or(Failure::Rejected)?;
                self.cursor.directory = folder.path.clone();
                self.index = 0;
            }
            Files::Parent { .. } if !self.cursor.directory.is_empty() => {
                let folder = std::mem::take(&mut self.cursor.directory);
                self.cursor.directory = parent(&folder).into();
                let index = self
                    .entries()
                    .position(|r| r.path == folder)
                    .ok_or(Failure::Rejected)?;
                self.index = index;
            }
            Files::Narrow { .. }
                if !self.import && self.selected().is_some_and(|r| r.skip.is_none()) =>
            {
                self.cursor.scoped = true;
            }
            _ => return Err(Failure::Rejected),
        }
        self.token = random().map_err(|_| Failure::Unavailable)?;
        self.cursor.change = None;
        Ok(())
    }

    pub(super) fn refresh(&mut self, rows: Vec<Item>) -> TransferResult<()> {
        let selected = self.selected().map(|r| r.path.clone());
        let changed = self.rows != rows;
        self.rows = rows;
        let missing = !self.directory_exists(&self.cursor.directory);
        if missing {
            self.cursor.directory.clear();
        }
        let position = self
            .entries()
            .position(|r| Some(&r.path) == selected.as_ref());
        self.index = position.unwrap_or(0);
        self.cursor.change = Some(if missing || (selected.is_some() && position.is_none()) {
            Change::Missing
        } else if changed {
            Change::Changed
        } else {
            Change::Unchanged
        });
        self.grant = None;
        self.conflict = false;
        self.cursor.scoped = false;
        self.token = random().map_err(|_| Failure::Unavailable)?;
        self.started = Instant::now();
        Ok(())
    }

    pub(super) fn page(&self) -> Page {
        let mut page = Page {
            token: self.token,
            sandbox: self.id,
            import: self.import,
            reply: self.reply,
            count: self.entries().count(),
            index: self.index,
            directory: tail(&self.cursor.directory, 32),
            scoped: self.cursor.scoped,
            change: self.cursor.change,
            directories: self
                .scope()
                .filter(|row| row.directory == Some(true))
                .count(),
            target: if self.import {
                "project".into()
            } else {
                format!("fencel-{:016x}", self.id)
            },
            folder: self
                .grant
                .as_ref()
                .map(|g| tail(&g.path.to_string_lossy(), 80))
                .unwrap_or_default(),
            ..Default::default()
        };
        (page.files, page.bytes, page.skipped) = self.totals();
        let start = self.index / PAGE * PAGE;
        for (i, row) in self.entries().enumerate().skip(start).take(PAGE) {
            let kind = if let Some(reason) = &row.skip {
                format!("skip: {}", plain(reason, 12))
            } else if row.directory == Some(true) {
                "dir".into()
            } else {
                format!("{} B", row.size())
            };
            let name = row.path.rsplit('/').next().unwrap_or_default();
            page.names
                .push(format!("{}  {}  ·  {}", i + 1, tail(name, 16), kind));
        }
        if let Some(row) = self.selected() {
            page.selected = plain(&row.path, 384);
            page.open = row.directory == Some(true);
            page.selectable = row.skip.is_none();
            page.text = row.text();
        }
        // Keep the exact selection even if escaped names and the text sample
        // would overflow a 2 KiB datagram with its response envelope.
        let large = |page: &Page| serde_json::to_vec(page).map_or(true, |b| b.len() > 1740);
        if large(&page) {
            page.text = "Preview truncated".into();
        }
        if large(&page) {
            page.directory = tail(&page.directory, 12);
            page.folder = tail(&page.folder, 32);
            for (i, name) in page.names.iter_mut().enumerate() {
                *name = format!("{}  {}", start + i + 1, tail(name, 14));
            }
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_rejects_paths_missing_parents_and_ambiguous_records() {
        let mut seen = std::collections::HashMap::new();
        for path in [
            "",
            "/escape",
            "a/..",
            ".",
            "..",
            "../x",
            "missing/leaf",
            "a\\b",
            "x:y",
            "out\nside",
            "x\u{202e}txt",
            "a//b",
        ] {
            let item = Item {
                path: path.into(),
                data: None,
                executable: None,
                skip: None,
                directory: Some(true),
            };
            assert_eq!(item.validate(&mut seen), Err(Failure::Rejected), "{path}");
        }
        for row in [
            serde_json::json!({"path":"a","data":"eA==","directory":true,"executable":false}),
            serde_json::json!({"path":"b","skip":"protected","data":"eA==","executable":false}),
            serde_json::json!({"path":"c","directory":false}),
            serde_json::json!({"path":"d","data":"!" ,"executable":true}),
            serde_json::json!({"path":"e","skip":"<script>"}),
        ] {
            let row: Item = serde_json::from_value(row).unwrap();
            assert_eq!(row.validate(&mut seen), Err(Failure::Rejected));
        }
        let row = Item {
            path: "safe".into(),
            data: None,
            executable: None,
            skip: None,
            directory: Some(true),
        };
        row.validate(&mut seen).unwrap();
        assert_eq!(row.validate(&mut seen), Err(Failure::Rejected));
        for kind in [
            "enter",
            "parent",
            "narrow",
            "refresh",
            "select",
            "destination",
        ] {
            let value = serde_json::json!({"kind":kind,"token":42,"path":"../../outside"});
            assert!(serde_json::from_value::<Files>(value).is_err());
        }
    }
}
