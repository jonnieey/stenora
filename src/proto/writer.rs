//! Database reads and writes the LibreOffice macros drive directly.
//!
//! Linking and loading go through the engine because they change the session;
//! the remaining Writer requests (client details, invoice lines and the next
//! invoice number) are plain database operations. They live behind
//! [`WriterData`] so the byte-level handler can be replayed without a live
//! SQLite connection.
//!
//! The shapes mirror the 8.6.0 reference exactly, including its billing data
//! model: rates are stored in hundredths, minutes round up past 29 seconds,
//! and the invoice number is incremented on every read.

use std::path::{Path, PathBuf};

use crate::domain::{LoggedSentence, StoreError};

/// The client block `client\n` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientRecord {
    pub name: String,
    pub address: [String; 4],
    pub postcode: String,
    pub phone: String,
    pub email: String,
    /// `Clients.Doc_format`; empty means use the configured autosave format.
    pub doc_format: String,
}

impl ClientRecord {
    /// The eight newline-terminated lines the macro splits on.
    pub fn block(&self) -> String {
        let mut block = String::new();
        for line in [
            &self.name,
            &self.address[0],
            &self.address[1],
            &self.address[2],
            &self.address[3],
            &self.postcode,
            &self.phone,
            &self.email,
        ] {
            block.push_str(line);
            block.push('\n');
        }
        block
    }
}

/// One finished (`Status = 2`) job belonging to the selected client.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedJob {
    pub audio_file: PathBuf,
    /// `Stenora.Start_date`, normally `YYYYMMDD`.
    pub start_date: String,
    pub run_time: i64,
    /// `Stenora.Rate`, in hundredths.
    pub rate: i64,
}

/// The single `Invoices` row that supplies the invoice header and next number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceInfo {
    pub invoice_no: i64,
    pub table_name: String,
    pub doc_cell: String,
    pub calc_cell: String,
}

/// Reads and writes the tables the Writer macros use directly.
pub trait WriterData {
    /// `SELECT AudioFile FROM Stenora WHERE Document LIKE '%name%'`.
    fn audio_for_document(&self, document: &str) -> Result<Option<PathBuf>, StoreError>;

    /// The selected client's block, or `None` when the id is unknown.
    fn client(&self, client_id: i64) -> Result<Option<ClientRecord>, StoreError>;

    /// The finished, not-yet-invoiced jobs for a client, in row order.
    fn finished_jobs(&self, client_id: i64) -> Result<Vec<FinishedJob>, StoreError>;

    /// The invoice header and current number, if the `Invoices` row exists.
    fn invoice_info(&self) -> Result<Option<InvoiceInfo>, StoreError>;

    /// Return the current invoice number and increment it, as `GetInvoiceNo`
    /// does. A missing row is created with the reference's default.
    fn next_invoice_number(&mut self) -> Result<i64, StoreError>;

    /// Store one finished monitored sentence for `filename` at `timestamp`.
    fn record_sentence(
        &mut self,
        filename: &Path,
        timestamp: &str,
        words: &str,
    ) -> Result<(), StoreError>;

    /// Search one file's logged sentences. Implementations apply the
    /// reference's word-then-timestamp fallback.
    fn search_sentences(
        &self,
        filename: &Path,
        query: &str,
    ) -> Result<Vec<LoggedSentence>, StoreError>;
}

/// A writer data source with no rows and no persistence, used when the
/// database cannot be opened.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptyWriterData;

impl WriterData for EmptyWriterData {
    fn audio_for_document(&self, _document: &str) -> Result<Option<PathBuf>, StoreError> {
        Ok(None)
    }

    fn client(&self, _client_id: i64) -> Result<Option<ClientRecord>, StoreError> {
        Ok(None)
    }

    fn finished_jobs(&self, _client_id: i64) -> Result<Vec<FinishedJob>, StoreError> {
        Ok(Vec::new())
    }

    fn invoice_info(&self) -> Result<Option<InvoiceInfo>, StoreError> {
        Ok(None)
    }

    fn next_invoice_number(&mut self) -> Result<i64, StoreError> {
        Ok(10000)
    }

    fn record_sentence(
        &mut self,
        _filename: &Path,
        _timestamp: &str,
        _words: &str,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    fn search_sentences(
        &self,
        _filename: &Path,
        _query: &str,
    ) -> Result<Vec<LoggedSentence>, StoreError> {
        Ok(Vec::new())
    }
}

/// Render the reference's invoice reply.
///
/// Returns `None` when there is nothing to invoice; the reference then shows
/// an error dialog and sends no bytes.
pub fn invoice_lines(jobs: &[FinishedJob], invoice: &InvoiceInfo) -> Option<String> {
    if jobs.is_empty() {
        return None;
    }

    let mut text = String::new();
    let mut total = 0.0;
    for job in jobs {
        // `str.rindex('/')` on the stored key, then everything after it.
        let audio = job
            .audio_file
            .to_string_lossy()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let date = invoice_date(&job.start_date);
        let (mut minutes, seconds) = (job.run_time / 60, job.run_time % 60);
        if seconds > 29 {
            minutes += 1;
        }
        let value = (minutes * job.rate) as f64 / 100.0;
        total += value;
        text.push_str(&format!(
            "{audio}\t{date}\t{minutes}\t@{rate}\t{value:.2}\n",
            rate = job.rate
        ));
    }

    text.push_str(&format!("\t\t\tTotal\t{total:.2}\n"));
    text.push_str(&format!(
        "END\t{}\t{}\t{}\t{}\n",
        invoice.invoice_no, invoice.table_name, invoice.doc_cell, invoice.calc_cell
    ));
    Some(text)
}

/// `YYYYMMDD` -> `dd/mm/yy`, tolerating dates from an older database.
fn invoice_date(start_date: &str) -> String {
    let digits: Vec<char> = start_date.chars().collect();
    if digits.len() >= 8 && digits.iter().all(char::is_ascii_digit) {
        let part = |start: usize, end: usize| -> String { digits[start..end].iter().collect() };
        format!("{}/{}/{}", part(6, 8), part(4, 6), part(2, 4))
    } else {
        start_date.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoice_lines_round_minutes_and_format_hundredths() {
        let jobs = vec![FinishedJob {
            audio_file: PathBuf::from("/home/example/audio/panel-discussion.mp4"),
            start_date: "20240201".to_string(),
            run_time: 5_400,
            rate: 2,
        }];
        let invoice = InvoiceInfo {
            invoice_no: 10_000,
            table_name: "Table1".to_string(),
            doc_cell: "F2".to_string(),
            calc_cell: "Invoice_Number".to_string(),
        };

        assert_eq!(
            invoice_lines(&jobs, &invoice).expect("lines"),
            "panel-discussion.mp4\t01/02/24\t90\t@2\t1.80\n\
             \t\t\tTotal\t1.80\n\
             END\t10000\tTable1\tF2\tInvoice_Number\n"
        );
    }

    #[test]
    fn seconds_past_twenty_nine_round_up_and_totals_accumulate() {
        let jobs = vec![
            FinishedJob {
                audio_file: PathBuf::from("/a.flac"),
                start_date: "20240115".to_string(),
                run_time: 30,
                rate: 25,
            },
            FinishedJob {
                audio_file: PathBuf::from("/b.flac"),
                start_date: "20240116".to_string(),
                run_time: 61,
                rate: 30,
            },
        ];
        let invoice = InvoiceInfo {
            invoice_no: 7,
            table_name: "T".to_string(),
            doc_cell: "D".to_string(),
            calc_cell: "C".to_string(),
        };

        assert_eq!(
            invoice_lines(&jobs, &invoice).expect("lines"),
            "a.flac\t15/01/24\t1\t@25\t0.25\n\
             b.flac\t16/01/24\t1\t@30\t0.30\n\
             \t\t\tTotal\t0.55\n\
             END\t7\tT\tD\tC\n"
        );
    }

    #[test]
    fn no_finished_jobs_means_no_reply() {
        let invoice = InvoiceInfo {
            invoice_no: 1,
            table_name: String::new(),
            doc_cell: String::new(),
            calc_cell: String::new(),
        };
        assert!(invoice_lines(&[], &invoice).is_none());
    }

    #[test]
    fn a_client_block_keeps_empty_lines() {
        let client = ClientRecord {
            name: "Example Client Ltd".to_string(),
            address: [
                "1 Example Street".to_string(),
                "Exampleville".to_string(),
                "Example County".to_string(),
                String::new(),
            ],
            postcode: "EXAMPLE1".to_string(),
            phone: "+44 0000 000000".to_string(),
            email: "billing@example.com".to_string(),
            doc_format: String::new(),
        };
        assert_eq!(
            client.block(),
            "Example Client Ltd\n1 Example Street\nExampleville\nExample County\n\
             \nEXAMPLE1\n+44 0000 000000\nbilling@example.com\n"
        );
    }
}
