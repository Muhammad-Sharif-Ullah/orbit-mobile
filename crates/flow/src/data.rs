//! Data tables: one flow run per row.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ast::DataSource;

/// One data row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Shown in reports: the `name` or `id` column if present, else `row N`.
    pub label: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DataError {
    #[error("cannot read data file {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("data file {path} line {line}: {message}")]
    Csv { path: PathBuf, line: u64, message: String },
    #[error("data file {0} has a header but no rows")]
    Empty(PathBuf),
}

/// Column names of a CSV file.
pub fn csv_headers(path: &Path) -> Result<Vec<String>, DataError> {
    let mut r = reader(path)?;
    let headers = r.headers().map_err(|e| csv_err(path, &e))?;
    Ok(headers.iter().map(|h| h.trim().to_string()).collect())
}

fn reader(path: &Path) -> Result<csv::Reader<std::fs::File>, DataError> {
    let file = std::fs::File::open(path).map_err(|source| DataError::Io { path: path.to_path_buf(), source })?;
    Ok(csv::ReaderBuilder::new().trim(csv::Trim::All).from_reader(file))
}

fn csv_err(path: &Path, e: &csv::Error) -> DataError {
    DataError::Csv {
        path: path.to_path_buf(),
        line: e.position().map_or(0, csv::Position::line),
        message: e.to_string(),
    }
}

fn label(values: &BTreeMap<String, String>, n: usize) -> String {
    values
        .get("name")
        .or_else(|| values.get("id"))
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("row {n}"))
}

/// Load every row of a data source.
pub fn load_rows(source: &DataSource) -> Result<Vec<Row>, DataError> {
    match source {
        DataSource::Inline(rows) => Ok(rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let values: BTreeMap<String, String> = r.iter().cloned().collect();
                Row { label: label(&values, i + 1), values }
            })
            .collect()),
        DataSource::Csv(path) => {
            let mut r = reader(path)?;
            let headers: Vec<String> = r.headers().map_err(|e| csv_err(path, &e))?.iter().map(str::to_string).collect();
            let mut rows = Vec::new();
            for (i, rec) in r.records().enumerate() {
                let rec = rec.map_err(|e| csv_err(path, &e))?;
                let values: BTreeMap<String, String> =
                    headers.iter().cloned().zip(rec.iter().map(str::to_string)).collect();
                rows.push(Row { label: label(&values, i + 1), values });
            }
            if rows.is_empty() {
                return Err(DataError::Empty(path.clone()));
            }
            Ok(rows)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_csv_with_labels() {
        let dir = std::env::temp_dir().join(format!("orbit-data-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("users.csv");
        std::fs::write(&p, "name, username,password\nalice, al ,x\n,bob,y\n").unwrap();
        let rows = load_rows(&DataSource::Csv(p.clone())).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "alice");
        assert_eq!(rows[0].values["username"], "al");
        assert_eq!(rows[1].label, "row 2");
        assert_eq!(csv_headers(&p).unwrap(), vec!["name", "username", "password"]);

        std::fs::write(&p, "a,b\n1,2,3\n").unwrap();
        assert!(matches!(load_rows(&DataSource::Csv(p.clone())), Err(DataError::Csv { .. })));
        std::fs::write(&p, "a,b\n").unwrap();
        assert!(matches!(load_rows(&DataSource::Csv(p)), Err(DataError::Empty(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_file_is_clear() {
        let e = load_rows(&DataSource::Csv("/nope/x.csv".into())).unwrap_err();
        assert!(e.to_string().contains("/nope/x.csv"));
    }
}
