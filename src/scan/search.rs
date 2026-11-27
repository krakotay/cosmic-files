use std::path;

use crate::item::SearchItem;
use crate::location::{SearchLocation, SearchMode, has_globstar};
use crate::scan::uri_to_path;
use crate::trash::{Trash, TrashExt};

enum SearchPattern {
    Text(regex::Regex),
    Glob(glob::Pattern),
}

pub fn scan_search<F: Fn(SearchItem) -> bool + Sync>(
    search_location: &SearchLocation,
    term: &str,
    show_hidden: bool,
    mode: SearchMode,
    is_cancelled: impl Fn() -> bool + Sync,
    callback: F,
) {
    if term.is_empty() {
        return;
    }

    let glob_term = term
        .trim_start_matches("./")
        .trim_end_matches(path::is_separator);
    let pattern = match mode {
        SearchMode::Text => {
            let pattern = regex::escape(term);
            match regex::RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()
            {
                Ok(regex) => SearchPattern::Text(regex),
                Err(err) => {
                    log::warn!("failed to parse regex {pattern:?}: {err}");
                    return;
                }
            }
        }
        SearchMode::Glob => match glob::Pattern::new(glob_term) {
            Ok(pattern) => SearchPattern::Glob(pattern),
            Err(_) => return,
        },
    };
    let matches_name = |name: &str| match &pattern {
        SearchPattern::Text(regex) => regex.is_match(name),
        SearchPattern::Glob(pattern) => pattern.matches(name),
    };
    let glob_options = glob::MatchOptions {
        require_literal_separator: true,
        ..glob::MatchOptions::new()
    };
    let dirs_only = term.ends_with(path::is_separator);
    let max_depth = (mode == SearchMode::Glob && !has_globstar(glob_term))
        .then(|| glob_term.split(path::is_separator).count());

    match search_location {
        SearchLocation::Path(tab_path) => {
            ignore::WalkBuilder::new(tab_path)
                .standard_filters(false)
                .hidden(!show_hidden)
                .max_depth(max_depth)
                //TODO: only use this on supported targets
                .same_file_system(true)
                .build_parallel()
                .run(|| {
                    Box::new(|entry_res| {
                        if is_cancelled() {
                            return ignore::WalkState::Quit;
                        }
                        let Ok(entry) = entry_res else {
                            // Skip invalid entries
                            return ignore::WalkState::Skip;
                        };

                        if mode == SearchMode::Glob && entry.depth() == 0 {
                            return ignore::WalkState::Continue;
                        }

                        let Some(file_name) = entry.file_name().to_str() else {
                            // Skip anything with an invalid name
                            return ignore::WalkState::Skip;
                        };

                        let path = entry.path();
                        let matches = match &pattern {
                            SearchPattern::Text(regex) => regex.is_match(file_name),
                            SearchPattern::Glob(pattern) => {
                                (!dirs_only || entry.file_type().is_some_and(|kind| kind.is_dir()))
                                    && path.strip_prefix(tab_path).is_ok_and(|relative| {
                                        pattern.matches_path_with(relative, glob_options)
                                    })
                            }
                        };

                        if matches {
                            let metadata = match entry.metadata() {
                                Ok(ok) => ok,
                                Err(err) => {
                                    log::warn!(
                                        "failed to read metadata for entry at {}: {}",
                                        path.display(),
                                        err
                                    );
                                    return ignore::WalkState::Continue;
                                }
                            };

                            if !callback(SearchItem::Path(
                                path.to_path_buf(),
                                file_name.to_string(),
                                metadata,
                            )) {
                                return ignore::WalkState::Quit;
                            }
                        }

                        ignore::WalkState::Continue
                    })
                });
        }
        SearchLocation::Recents => {
            let recent_files = match recently_used_xbel::parse_file() {
                Ok(recent_files) => recent_files,
                Err(err) => {
                    log::warn!("Error reading recent files: {err:?}");
                    return;
                }
            };

            for bookmark in recent_files.bookmarks {
                if is_cancelled() {
                    break;
                }
                let path = uri_to_path(bookmark.href);
                if let Some(path) = path
                    && path.exists()
                {
                    let file_name = path.file_name();
                    if let Some(file_name) = file_name {
                        let file_name = file_name.to_string_lossy();
                        if matches_name(&file_name) {
                            match path.metadata() {
                                Ok(metadata) => {
                                    if !callback(SearchItem::Path(
                                        path.to_path_buf(),
                                        file_name.to_string(),
                                        metadata,
                                    )) {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    log::warn!(
                                        "failed to read metadata for entry at {}: {}",
                                        path.display(),
                                        err
                                    );
                                }
                            };
                        }
                    }
                }
            }
        }
        SearchLocation::Trash => {
            Trash::scan_search(callback, matches_name);
        }
    }
}
