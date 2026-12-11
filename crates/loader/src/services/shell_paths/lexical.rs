// SPDX-License-Identifier: GPL-3.0-or-later

//! Textual path grammar shared by the `Path*` and `PathCch*` families.
//!
//! These functions decide what a path string means as text: where its root
//! ends, which element is the file name, and what a concatenation or
//! canonicalization writes. They never resolve a path against a drive, and
//! they are generic over the unit so the narrow and wide forms share one
//! implementation.

use super::text::{Unit, starts_with_ascii};

/// The path separator both families accept.
pub(super) const SEPARATOR: u8 = b'\\';

pub(super) fn is_separator<U: Unit>(unit: U) -> bool {
    unit.as_byte() == Some(SEPARATOR)
}

pub(super) fn ends_with_separator<U: Unit>(path: &[U]) -> bool {
    path.last().is_some_and(|unit| is_separator(*unit))
}

pub(super) fn find_last_separator<U: Unit>(path: &[U]) -> Option<usize> {
    path.iter().rposition(|unit| is_separator(*unit))
}

/// Index of the first unit of the file name: after the last separator, or 0
/// for a relative path without one.
pub(super) fn file_name_start<U: Unit>(path: &[U]) -> usize {
    find_last_separator(path).map_or(0, |index| index + 1)
}

/// Whether the path begins with a drive letter and colon (`C:`).
pub(super) fn is_drive_prefix<U: Unit>(path: &[U]) -> bool {
    path.len() >= 2
        && path[0]
            .as_byte()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
        && path[1].as_byte() == Some(b':')
}

/// Whether the path begins with the `\\?\` extended-length prefix.
pub(super) fn has_extended_prefix<U: Unit>(path: &[U]) -> bool {
    path.len() >= 4
        && is_separator(path[0])
        && is_separator(path[1])
        && is_separator(path[3])
        && path[2].as_byte() == Some(b'?')
}

fn skip_separators<U: Unit>(path: &[U], mut index: usize) -> usize {
    while index < path.len() && is_separator(path[index]) {
        index += 1;
    }
    index
}

fn skip_component<U: Unit>(path: &[U], index: usize) -> usize {
    let mut index = skip_separators(path, index);
    while index < path.len() && !is_separator(path[index]) {
        index += 1;
    }
    index
}

fn skip_one_separator<U: Unit>(path: &[U], index: usize) -> usize {
    if index < path.len() && is_separator(path[index]) {
        index + 1
    } else {
        index
    }
}

/// Index of the first unit after the path root, which is what `PathCchSkipRoot`
/// reports: after a drive letter and colon, or after a UNC server/share pair,
/// including the separator that follows either.
pub(super) fn skip_root<U: Unit>(path: &[U]) -> usize {
    if has_extended_prefix(path) {
        if starts_with_ascii(&path[4..], "UNC\\") {
            let index = skip_component(path, 8);
            let index = skip_one_separator(path, index);
            let index = skip_component(path, index);
            return skip_one_separator(path, index);
        }
        let index = skip_component(path, 4);
        return skip_one_separator(path, index);
    }
    if path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]) {
        let index = skip_component(path, 2);
        let index = skip_one_separator(path, index);
        let index = skip_component(path, index);
        return skip_one_separator(path, index);
    }
    if path.first().is_some_and(|unit| is_separator(*unit)) {
        return 1;
    }
    if is_drive_prefix(path) {
        return skip_one_separator(path, 2);
    }
    0
}

/// The root prefix in canonical form: a bare drive prefix becomes `C:\` so a
/// canonical path always names a volume.
pub(super) fn canonical_root<U: Unit>(path: &[U]) -> Vec<U> {
    let root_end = skip_root(path);
    let mut root = path[..root_end].to_vec();
    if is_drive_prefix(path) && root_end == 2 {
        root.push(U::from_byte(SEPARATOR));
    }
    root
}

/// Whether the path is fully qualified by the shell path rules: it begins with
/// a drive prefix or with two separators.
pub(super) fn is_fully_qualified<U: Unit>(path: &[U]) -> bool {
    is_drive_prefix(path) || (path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]))
}

/// `PathCchIsRoot`: whether the whole string is a volume root.
///
/// The public table defines the answers this implements: `c:\` is a root and
/// `c:` is not; a single leading separator with one element (`\path1`, `\`) is
/// a root; a two-separator path is a root when it has only a server, or a
/// server and share, without a trailing separator (`\\path1`,
/// `\\path1\path2`, `\\`); the extended forms follow the same shape under
/// their prefix.
pub(super) fn is_root_any<U: Unit>(path: &[U]) -> bool {
    if path.is_empty() {
        return false;
    }
    if has_extended_prefix(path) {
        let mut index = 4;
        let unc = starts_with_ascii(&path[4..], "UNC\\");
        if unc {
            index = 8;
        }
        // Count the elements after the prefix. A trailing separator is only
        // part of the root for a bare drive or volume element.
        let mut elements = 0;
        let mut cursor = index;
        loop {
            let start = skip_separators(path, cursor);
            if start >= path.len() {
                break;
            }
            cursor = skip_component(path, start);
            elements += 1;
            if cursor >= path.len() {
                break;
            }
        }
        if unc {
            return elements == 0 || (elements <= 2 && !ends_with_separator(path));
        }
        return elements == 1 && path.last().is_some_and(|unit| is_separator(*unit));
    }
    if path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]) {
        if path.len() == 2 {
            return true;
        }
        if ends_with_separator(path) {
            return false;
        }
        let elements = path[2..]
            .split(|unit| is_separator(*unit))
            .filter(|element| !element.is_empty())
            .count();
        return elements <= 2;
    }
    if is_separator(path[0]) {
        if path.len() == 1 {
            return true;
        }
        return !ends_with_separator(path)
            && !path[1..]
                .split(|unit| is_separator(*unit))
                .skip(1)
                .any(|element| !element.is_empty());
    }
    if is_drive_prefix(path) {
        return path.len() == 3 && is_separator(path[2]);
    }
    false
}

/// `PathIsRoot` of `shlwapi`: the documented roots are a drive root (`C:\`),
/// a bare drive (`C:`), a lone separator, and a complete UNC server/share
/// path without a trailing separator.
pub(super) fn is_root_legacy<U: Unit>(path: &[U]) -> bool {
    if path.is_empty() {
        return false;
    }
    if is_drive_prefix(path) {
        return path.len() == 2 || (path.len() == 3 && is_separator(path[2]));
    }
    if path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]) {
        if path.len() == 2 {
            return true;
        }
        if ends_with_separator(path) {
            return false;
        }
        let elements = path[2..]
            .split(|unit| is_separator(*unit))
            .filter(|element| !element.is_empty())
            .count();
        return elements == 2;
    }
    path.len() == 1 && is_separator(path[0])
}

/// Appends `more` to `base` as `PathCombine` documents: a fully qualified
/// `more` replaces the base, a single leading separator keeps only the base
/// root, and an ordinary name is appended with one separator between them.
pub(super) fn combine<U: Unit>(base: &[U], more: &[U]) -> Vec<U> {
    if is_fully_qualified(more) || base.is_empty() {
        return more.to_vec();
    }
    if !more.is_empty() && is_separator(more[0]) {
        let root = canonical_root(base);
        let mut result = root;
        result.extend_from_slice(&more[1..]);
        return result;
    }
    let mut result = base.to_vec();
    if !ends_with_separator(&result) {
        result.push(U::from_byte(SEPARATOR));
    }
    result.extend_from_slice(more);
    result
}

/// Removes the leading `.\` and `..\` elements of a path, which `PathAppend`
/// documents it strips from its in/out argument.
pub(super) fn strip_leading_dots<U: Unit>(path: &[U]) -> &[U] {
    let mut index = 0;
    loop {
        if path.len() >= index + 3
            && path[index].as_byte() == Some(b'.')
            && path[index + 1].as_byte() == Some(b'.')
            && is_separator(path[index + 2])
        {
            index += 3;
            continue;
        }
        if path.len() >= index + 2
            && path[index].as_byte() == Some(b'.')
            && is_separator(path[index + 1])
        {
            index += 2;
            continue;
        }
        break;
    }
    &path[index..]
}

/// Removes the file name and its leading separator, as
/// `PathCchRemoveFileSpec` documents. `None` is a root or empty result that
/// must be left unaltered.
pub(super) fn remove_file_spec<U: Unit>(path: &[U]) -> Option<Vec<U>> {
    let root_end = skip_root(path);
    if root_end == path.len() {
        return None;
    }
    if ends_with_separator(path) {
        return Some(path[..path.len() - 1].to_vec());
    }
    match find_last_separator(path) {
        Some(index) => {
            let mut result = path[..index].to_vec();
            if (is_drive_prefix(&result) && result.len() == 2)
                || (result.is_empty() && is_separator(path[0]))
            {
                result.push(U::from_byte(SEPARATOR));
            }
            Some(result)
        }
        None => Some(Vec::new()),
    }
}

/// Removes one trailing separator unless the whole string is a root.
pub(super) fn remove_backslash<U: Unit>(path: &[U]) -> Option<Vec<U>> {
    if !ends_with_separator(path) || skip_root(path) == path.len() {
        return None;
    }
    Some(path[..path.len() - 1].to_vec())
}

/// The index of the `.` that starts the file extension, or `path.len()`.
/// A valid extension has no space, as `PathFindExtension` documents.
pub(super) fn extension_start<U: Unit>(path: &[U]) -> usize {
    let name = file_name_start(path);
    let mut index = path.len();
    while index > name {
        index -= 1;
        match path[index].as_byte() {
            Some(b'.') => return index,
            Some(b'\\') | Some(b' ') => break,
            _ => {}
        }
    }
    path.len()
}

/// Builds the rename result `PathRenameExtension` writes, or `None` when the
/// new extension would exceed `MAX_PATH`.
pub(super) fn rename_extension<U: Unit>(path: &[U], extension: &[U]) -> Option<Vec<U>> {
    let start = extension_start(path);
    let mut result = path[..start].to_vec();
    if !extension.is_empty() {
        if !is_separator(extension[0]) && extension[0].as_byte() != Some(b'.') {
            result.push(U::from_byte(b'.'));
        }
        result.extend_from_slice(extension);
    }
    (result.len() < super::MAX_PATH).then_some(result)
}

/// Canonicalizes a path in place as `PathCanonicalize` and
/// `PathCchCanonicalizeEx` share: `.` elements vanish, `..` elements remove
/// their predecessor, and a root is never removed. With `empty_root` an empty
/// result becomes a single separator, the `PathCch` contract.
pub(super) fn canonicalize<U: Unit>(path: &[U], empty_root: bool) -> Vec<U> {
    let root_end = skip_root(path);
    let rooted = root_end > 0;
    let mut elements: Vec<&[U]> = Vec::new();
    for element in path[root_end..].split(|unit| is_separator(*unit)) {
        if element.is_empty() {
            continue;
        }
        if element.len() == 1 && element[0].as_byte() == Some(b'.') {
            continue;
        }
        if element.len() == 2
            && element[0].as_byte() == Some(b'.')
            && element[1].as_byte() == Some(b'.')
        {
            if elements.pop().is_none() && !rooted {
                // A relative path cannot climb above itself; the element is
                // dropped, matching the root clamp of the rooted forms.
            }
            continue;
        }
        elements.push(element);
    }
    let mut result = canonical_root(path);
    for element in elements {
        if !result.is_empty() && !ends_with_separator(&result) {
            result.push(U::from_byte(SEPARATOR));
        }
        result.extend_from_slice(element);
    }
    if result.is_empty() && empty_root {
        result.push(U::from_byte(SEPARATOR));
    }
    result
}

/// Canonicalizes a path in place as `PathCchCanonicalizeEx` does: the same
/// rules as [`canonicalize`] plus the trailing-dot and trailing-space
/// normalization of each element, and the whole-path trailing-period rule
/// that keeps a trailing wildcard intact.
pub(super) fn canonicalize_normalized<U: Unit>(path: &[U], normalize: bool) -> Vec<U> {
    let root_end = skip_root(path);
    let mut elements: Vec<Vec<U>> = Vec::new();
    for element in path[root_end..].split(|unit| is_separator(*unit)) {
        if element.is_empty() {
            continue;
        }
        if element.len() == 1 && element[0].as_byte() == Some(b'.') {
            continue;
        }
        if element.len() == 2
            && element[0].as_byte() == Some(b'.')
            && element[1].as_byte() == Some(b'.')
        {
            elements.pop();
            continue;
        }
        let mut element = element.to_vec();
        if normalize {
            while element
                .last()
                .is_some_and(|unit| matches!(unit.as_byte(), Some(b'.') | Some(b' ')))
            {
                // A trailing wildcard keeps the periods after it.
                if element.last().and_then(|unit| unit.as_byte()) == Some(b'.')
                    && element.len() >= 2
                    && element[element.len() - 2].as_byte() == Some(b'*')
                {
                    break;
                }
                element.pop();
            }
        }
        if element.is_empty() {
            continue;
        }
        elements.push(element);
    }
    let mut result = canonical_root(path);
    for element in elements {
        if !result.is_empty() && !ends_with_separator(&result) {
            result.push(U::from_byte(SEPARATOR));
        }
        result.extend_from_slice(&element);
    }
    if result.is_empty() {
        result.push(U::from_byte(SEPARATOR));
    }
    result
}
