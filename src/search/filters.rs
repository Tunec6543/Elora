use std::time::SystemTime;

use chrono::{Local, NaiveDate};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchMode {
    #[default]
    Automatic,
    Name,
    Extension,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterError {
    EmptyQuery,
    InvalidExtension,
    InvalidSize,
    InvalidDate,
    InvalidRange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFilter {
    matcher: QueryMatcher,
    minimum_size: Option<u64>,
    maximum_size: Option<u64>,
    modified_after: Option<NaiveDate>,
    modified_before: Option<NaiveDate>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum QueryMatcher {
    Name(String),
    Extensions(Vec<String>),
}

impl SearchFilter {
    pub fn parse(
        query: &str,
        mode: SearchMode,
        minimum_size_mb: &str,
        maximum_size_mb: &str,
        modified_after: &str,
        modified_before: &str,
    ) -> Result<Self, FilterError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(FilterError::EmptyQuery);
        }

        let matcher = match mode {
            SearchMode::Name => QueryMatcher::Name(query.to_lowercase()),
            SearchMode::Extension => parse_extensions(query)?,
            SearchMode::Automatic
                if query.contains(',') || (query.starts_with('.') && !query[1..].contains('.')) =>
            {
                parse_extensions(query)?
            }
            SearchMode::Automatic => QueryMatcher::Name(query.to_lowercase()),
        };

        let minimum_size = parse_size(minimum_size_mb, true)?;
        let maximum_size = parse_size(maximum_size_mb, false)?;
        if minimum_size
            .zip(maximum_size)
            .is_some_and(|(minimum, maximum)| minimum > maximum)
        {
            return Err(FilterError::InvalidRange);
        }
        let modified_after = parse_date(modified_after)?;
        let modified_before = parse_date(modified_before)?;
        if modified_after
            .zip(modified_before)
            .is_some_and(|(after, before)| after > before)
        {
            return Err(FilterError::InvalidRange);
        }

        Ok(Self {
            matcher,
            minimum_size,
            maximum_size,
            modified_after,
            modified_before,
        })
    }

    pub fn matches(&self, name: &str, size: u64, modified: Option<SystemTime>) -> bool {
        let name_matches = match &self.matcher {
            QueryMatcher::Name(query) => name.to_lowercase().contains(query),
            QueryMatcher::Extensions(extensions) => std::path::Path::new(name)
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    let extension = extension.to_lowercase();
                    extensions.iter().any(|candidate| candidate == &extension)
                }),
        };
        if !name_matches
            || self.minimum_size.is_some_and(|minimum| size < minimum)
            || self.maximum_size.is_some_and(|maximum| size > maximum)
        {
            return false;
        }

        if self.modified_after.is_none() && self.modified_before.is_none() {
            return true;
        }
        let Some(modified) = modified else {
            return false;
        };
        let modified_date = chrono::DateTime::<Local>::from(modified).date_naive();
        !self
            .modified_after
            .is_some_and(|after| modified_date < after)
            && !self
                .modified_before
                .is_some_and(|before| modified_date > before)
    }
}

fn parse_extensions(query: &str) -> Result<QueryMatcher, FilterError> {
    let extensions: Vec<String> = query
        .split(',')
        .map(str::trim)
        .map(|extension| extension.trim_start_matches('*').trim_start_matches('.'))
        .filter(|extension| !extension.is_empty())
        .map(str::to_lowercase)
        .collect();
    if extensions.is_empty() {
        Err(FilterError::InvalidExtension)
    } else {
        Ok(QueryMatcher::Extensions(extensions))
    }
}

fn parse_size(value: &str, round_up: bool) -> Result<Option<u64>, FilterError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let megabytes = value
        .trim()
        .parse::<f64>()
        .map_err(|_| FilterError::InvalidSize)?;
    if !megabytes.is_finite() || megabytes < 0.0 {
        return Err(FilterError::InvalidSize);
    }
    let bytes = megabytes * 1024.0 * 1024.0;
    if bytes > u64::MAX as f64 {
        return Err(FilterError::InvalidSize);
    }
    Ok(Some(if round_up {
        bytes.ceil() as u64
    } else {
        bytes.floor() as u64
    }))
}

fn parse_date(value: &str) -> Result<Option<NaiveDate>, FilterError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
        .map(Some)
        .map_err(|_| FilterError::InvalidDate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(query: &str, mode: SearchMode) -> SearchFilter {
        SearchFilter::parse(query, mode, "", "", "", "").unwrap()
    }

    #[test]
    fn matches_names_partially_and_without_case_sensitivity() {
        let filter = filter("PHOTO", SearchMode::Name);
        assert!(filter.matches("summer-photo.JPG", 0, None));
        assert!(!filter.matches("notes.txt", 0, None));
    }

    #[test]
    fn parses_dot_prefix_and_multiple_extensions() {
        let png = filter(".PnG", SearchMode::Automatic);
        assert!(png.matches("holiday.PNG", 0, None));
        assert!(!png.matches("holiday.jpg", 0, None));

        let many = filter("png, jpg, .webp", SearchMode::Extension);
        assert!(many.matches("holiday.JPG", 0, None));
        assert!(many.matches("holiday.webp", 0, None));
        assert!(!many.matches("holiday.gif", 0, None));
    }

    #[test]
    fn treats_filename_with_extension_as_a_name_query() {
        let filter = filter("photo.jpg", SearchMode::Automatic);
        assert!(filter.matches("summer-photo.JPG", 0, None));
        assert!(!filter.matches("photo.png", 0, None));
    }

    #[test]
    fn applies_size_and_modified_date_bounds() {
        let filter = SearchFilter::parse(
            ".txt",
            SearchMode::Automatic,
            "1",
            "2",
            "2024-01-01",
            "2024-12-31",
        )
        .unwrap();
        let in_range = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_704_067_200);
        assert!(filter.matches("file.txt", 1_500_000, Some(in_range)));
        assert!(!filter.matches("file.txt", 500_000, Some(in_range)));
        assert!(!filter.matches("file.txt", 1_500_000, None));
    }

    #[test]
    fn rejects_empty_or_invalid_filter_ranges() {
        assert_eq!(
            SearchFilter::parse("", SearchMode::Automatic, "", "", "", ""),
            Err(FilterError::EmptyQuery)
        );
        assert_eq!(
            SearchFilter::parse(".txt", SearchMode::Automatic, "2", "1", "", ""),
            Err(FilterError::InvalidRange)
        );
        assert_eq!(
            SearchFilter::parse(".txt", SearchMode::Automatic, "", "", "bad", ""),
            Err(FilterError::InvalidDate)
        );
    }
}
