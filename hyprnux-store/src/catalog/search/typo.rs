//! Typos: how far a typed term may be from a word, the bounded distance
//! check, and the trigrams that pick the words worth checking.

/// The most edits a term of `chars` characters may be from a word: none up
/// to 3 characters (`vlc` is typed right or not at all), 1 up to 7, 2 from
/// 8 on.
pub fn max_edits(chars: usize) -> usize {
    match chars {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// The optimal string alignment distance of `a` and `b` (insertions,
/// deletions, substitutions and swaps of two neighbours, each one edit, no
/// letter edited twice), when it is at most `max`; `None` past it. Stops as
/// soon as a row is past `max`, so a far word costs a few rows only.
pub fn distance_within(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let width = b.len() + 1;
    let mut before: Vec<usize> = vec![0; width];
    let mut previous: Vec<usize> = (0..width).collect();
    let mut current: Vec<usize> = vec![0; width];
    for i in 1..=a.len() {
        current[0] = i;
        let mut row_min = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            current[j] = best;
            row_min = row_min.min(best);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    Some(previous[b.len()]).filter(|distance| *distance <= max)
}

/// The padding around a word's trigrams: no folded word holds it.
const PAD: char = '\0';

/// The trigrams of `word` padded at both ends (`$fi`, `fir`, …, `ox$`),
/// each packed in one `u64` (three 21-bit code points), sorted and without
/// repeats. One edit changes at most three of them, a swap four.
pub fn trigrams(word: &[char]) -> Vec<u64> {
    let mut padded = Vec::with_capacity(word.len() + 2);
    padded.push(PAD);
    padded.extend_from_slice(word);
    padded.push(PAD);
    let mut grams: Vec<u64> = padded
        .windows(3)
        .map(|w| (u64::from(w[0]) << 42) | (u64::from(w[1]) << 21) | u64::from(w[2]))
        .collect();
    grams.sort_unstable();
    grams.dedup();
    grams
}

/// The trigrams a word within `edits` of a term with `grams` trigrams must
/// share with it: a swap breaks at most four, so `grams - 4 × edits`, and
/// at least one.
pub fn shared_needed(grams: usize, edits: usize) -> usize {
    grams.saturating_sub(4 * edits).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    fn within(a: &str, b: &str, max: usize) -> Option<usize> {
        distance_within(&chars(a), &chars(b), max)
    }

    #[test]
    fn the_bound_grows_with_the_term() {
        assert_eq!(
            [1, 3, 4, 7, 8, 20].map(max_edits),
            [0, 0, 1, 1, 2, 2],
            "1-3: exact, 4-7: one edit, 8+: two"
        );
    }

    #[test]
    fn the_distance_counts_a_swap_as_one_edit() {
        assert_eq!(within("firfox", "firefox", 1), Some(1));
        assert_eq!(within("gimpp", "gimp", 1), Some(1));
        assert_eq!(within("thunderbrid", "thunderbird", 2), Some(1));
        assert_eq!(within("libreofice", "libreoffice", 2), Some(1));
        assert_eq!(within("abc", "abc", 0), Some(0));
        // Past the bound: nothing, whatever the real distance.
        assert_eq!(within("firfx", "firefox", 1), None);
        assert_eq!(within("kitten", "sitting", 2), None);
        assert_eq!(within("kitten", "sitting", 3), Some(3));
        assert_eq!(within("a", "abcd", 2), None);
        assert_eq!(within("", "ab", 2), Some(2));
    }

    #[test]
    fn trigrams_are_padded_and_shared_by_near_words() {
        assert_eq!(trigrams(&chars("ab")).len(), 2);
        assert_eq!(trigrams(&chars("firefox")).len(), 7);
        let typed = trigrams(&chars("firfox"));
        let word = trigrams(&chars("firefox"));
        let shared = typed.iter().filter(|gram| word.contains(gram)).count();
        assert!(shared >= shared_needed(typed.len(), 1), "{shared}");
        assert_eq!(shared_needed(3, 1), 1);
        assert_eq!(shared_needed(12, 2), 4);
    }
}
