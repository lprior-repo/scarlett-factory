fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|letter| match letter {
            '\u{300}'..='\u{36f}' => None,
            other => Some(unaccented(other)),
        })
        .collect()
}

const fn unaccented(letter: char) -> char {
    match letter {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

pub(super) fn matches(query: &str, name: &str, description: Option<&str>) -> bool {
    let query = fold(query);
    let name = fold(name);
    let description = match description {
        Some(description) => fold(description),
        None => String::new(),
    };
    query
        .split_whitespace()
        .all(|term| name.contains(term) || description.contains(term))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PageItem {
    Page(usize),
    Gap,
}

pub(super) fn page_items(page: usize, count: usize) -> Vec<PageItem> {
    if count <= 7 {
        return (0..count).map(PageItem::Page).collect();
    }
    let first = match page.saturating_sub(1).min(count - 5).max(1) {
        2 => 1,
        start => start,
    };
    let last = match (page + 1).max(4).min(count - 2) {
        end if end == count - 3 => count - 2,
        end => end,
    };
    let mut items = vec![PageItem::Page(0)];
    if first > 1 {
        items.push(PageItem::Gap);
    }
    items.extend((first..=last).map(PageItem::Page));
    if last < count - 2 {
        items.push(PageItem::Gap);
    }
    items.push(PageItem::Page(count - 1));
    items
}

pub(super) fn truncate(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
