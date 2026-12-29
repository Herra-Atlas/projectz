//! Reads Strata's own output into the staged progress the page draws.
//!
//! `strata launch --no-tui` prints what it is doing while it does it: checking
//! files, downloading a missing piece, preparing a pack, starting the engine.
//! The page copies that shape -- stage, percentage, detail -- rather than
//! inventing a progress bar of its own.
//!
//! **This is a text parse, so it is deliberately forgiving.** Strata has no
//! promise that these lines stay stable, and a progress row that vanishes when a
//! word changes would be worse than the raw log. Anything unrecognised is simply
//! not a progress update; the line still reaches the log panel through the same
//! reader, so the information is never lost.

use serde::Serialize;

/// One recognised line of launch output.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StageUpdate {
    /// A short, human stage name for the row.
    pub stage: String,
    /// `None` for a line that moved the stage without reporting a percentage.
    pub percent: Option<u8>,
    /// The line itself, worth showing under the stage.
    pub detail: Option<String>,
}

/// Reads one line, or returns `None` when it says nothing about progress.
pub fn parse(line: &str) -> Option<StageUpdate> {
    let text = line.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    // Strata's file check reports `20.5 of 20.5 GB` rather than a percentage;
    // without this the bar sat still through the longest part of a first start.
    let percent = percent_in(text).or_else(|| gigabyte_progress(text));
    let stage = stage_for(&lower, percent)?;
    Some(StageUpdate {
        stage: stage.to_string(),
        percent,
        detail: Some(text.to_string()),
    })
}

/// The first `NN%` on the line, clamped to 0-100.
///
/// Hand-scanned rather than regex: three digits and one character, and a regex
/// dependency for it would be the largest thing in this module.
fn percent_in(text: &str) -> Option<u8> {
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'%' {
            continue;
        }
        let mut start = index;
        while start > 0 && bytes[start - 1].is_ascii_digit() && index - start < 3 {
            start -= 1;
        }
        if start == index {
            continue;
        }
        if let Ok(value) = text[start..index].parse::<u16>() {
            return Some(value.min(100) as u8);
        }
    }
    None
}

/// Reads a `12.6 of 20.5 GB` pair into a percentage.
///
/// The first number is the part already checked or downloaded; the second is the
/// whole. A line without both numbers, or with a zero whole, is not progress.
fn gigabyte_progress(text: &str) -> Option<u8> {
    let of = text.find(" of ")?;
    let gb = text[of + 4..].find(" GB")? + of + 4;
    let done = text[..of].split_whitespace().last()?.parse::<f64>().ok()?;
    let total = text[of + 4..gb].trim().parse::<f64>().ok()?;
    if !done.is_finite() || !total.is_finite() || total <= 0.0 {
        return None;
    }
    Some(((done / total) * 100.0).round().clamp(0.0, 100.0) as u8)
}

/// Which stage a line belongs to.
///
/// Order matters: "engine download" is a download first, and "model files
/// complete" is a check, not a load. The keywords are Strata's own words.
fn stage_for(lower: &str, percent: Option<u8>) -> Option<&'static str> {
    if percent == Some(100) && (lower.contains("ready") || lower.contains("serving")) {
        return Some("Ready");
    }
    // A check is named before a download: Strata's own check line says "nothing
    // is downloaded", and matching that word first labelled the whole file check
    // as a download.
    if lower.contains("check") || lower.contains("verif") || lower.contains("complete") {
        return Some("Checking model files");
    }
    if lower.contains("download") {
        return Some("Downloading");
    }
    if lower.contains("prepar") || lower.contains("pack") || lower.contains("shard") {
        return Some("Preparing model");
    }
    if lower.contains("engine") {
        return Some("Engine");
    }
    if lower.contains("start") || lower.contains("serv") || lower.contains("load") {
        return Some("Starting");
    }
    // A bare percentage with no words still moves the bar.
    percent.map(|_| "Working")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row from Strata's own screen: a check with a percentage and sizes.
    #[test]
    fn a_checking_line_becomes_a_stage_with_a_percentage() {
        let update = parse("Checking that the model files are complete: 34% - 7.2 / 20.5 GB").unwrap();
        assert_eq!(update.stage, "Checking model files");
        assert_eq!(update.percent, Some(34));
    }

    /// Ordinary chatter is not progress.
    #[test]
    fn a_plain_log_line_is_not_progress() {
        assert!(parse("[launch] using saved settings").is_none());
        assert!(parse("").is_none());
    }

    /// Completion is only called out when Strata says so.
    #[test]
    fn completion_is_recognised_by_its_own_words() {
        assert_eq!(parse("100% serving on 127.0.0.1:43137").unwrap().stage, "Ready");
        // A download that reaches 100% is still a download.
        assert_eq!(parse("Downloading draft layer 100%").unwrap().stage, "Downloading");
    }

    /// A percentage at the start, or with no other words, still counts.
    #[test]
    fn a_bare_percentage_still_moves_the_bar() {
        assert_eq!(parse("57%").unwrap(), StageUpdate {
            stage: "Working".to_string(),
            percent: Some(57),
            detail: Some("57%".to_string()),
        });
    }

    /// Strata's file check counts gigabytes instead of percent.
    #[test]
    fn a_gigabyte_pair_becomes_a_percentage() {
        let line = "Checking that the model files are complete (a few minutes for a big model; nothing is downloaded): 12.6 of 20.5 GB";
        let update = parse(line).unwrap();
        assert_eq!(update.stage, "Checking model files");
        assert_eq!(update.percent, Some(61));
        assert_eq!(parse("0.0 of 20.5 GB").unwrap().percent, Some(0));
        assert_eq!(parse("20.5 of 20.5 GB").unwrap().percent, Some(100));
    }
}
