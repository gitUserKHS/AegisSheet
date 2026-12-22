//! Matching for the command search and the searchable lists: case and spaces are ignored, Korean
//! can be typed as initial consonants (`ㅈㄹ` finds 정렬), and the syllable still being composed
//! matches as it grows (`저` finds 정렬 as well as 저장).

const INITIALS: [char; 19] = ['ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ'];
const FIRST: u32 = 0xAC00;
const LAST: u32 = 0xD7A3;
/// Vowels per initial and finals per vowel in the Unicode block of Hangul syllables.
const VOWELS: u32 = 21;
const FINALS: u32 = 28;

fn syllable(c: char) -> Option<u32> {
    (FIRST..=LAST).contains(&(c as u32)).then(|| c as u32 - FIRST)
}

fn initial(c: char) -> Option<char> {
    syllable(c).map(|s| INITIALS[(s / (VOWELS * FINALS)) as usize])
}

/// Does the typed character stand for `c`? `last`: it may still be in composition.
fn stands_for(typed: char, c: char, last: bool) -> bool {
    if typed == c || initial(c) == Some(typed) {
        return true;
    }
    match (syllable(typed), syllable(c)) {
        // an open syllable grows into a closed one: 저 -> 정
        (Some(t), Some(s)) if last && t % FINALS == 0 => t / FINALS == s / FINALS,
        _ => false,
    }
}

fn fold(text: &str) -> Vec<char> {
    text.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// Where one word is found: the position among the characters that are not spaces, and whether
/// a word of the text starts there.
fn position(word: &[char], text: &str) -> Option<(usize, bool)> {
    let chars = fold(text);
    let mut starts = Vec::with_capacity(chars.len());
    let mut fresh = true;
    for c in text.chars() {
        if c.is_whitespace() {
            fresh = true;
            continue;
        }
        for _ in c.to_lowercase() {
            starts.push(fresh);
            fresh = !c.is_alphanumeric();
        }
    }
    if word.is_empty() || word.len() > chars.len() {
        return None;
    }
    let fits = |at: usize| word.iter().enumerate().all(|(i, t)| stands_for(*t, chars[at + i], i + 1 == word.len()));
    let mut found = None;
    for (at, start) in starts.iter().enumerate().take(chars.len() - word.len() + 1) {
        if fits(at) {
            if *start {
                return Some((at, true));
            }
            found.get_or_insert((at, false));
        }
    }
    found
}

/// How well `query` matches `text`: higher is better, `None` when it does not. A whole match
/// beats a start, a start beats the start of a later word, and that beats the middle of a word.
/// Words typed in another order match too, below all of these.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let q = fold(query);
    if q.is_empty() {
        return Some(0);
    }
    let length = text.chars().count().min(60) as i32;
    if let Some((at, start)) = position(&q, text) {
        let base = match (at, start) {
            (0, _) if q.len() == fold(text).len() => 1000,
            (0, _) => 800,
            (_, true) => 600,
            _ => 400,
        };
        return Some(base - length);
    }
    let words: Vec<Vec<char>> = query.split_whitespace().map(fold).collect();
    (words.len() > 1 && words.iter().all(|w| position(w, text).is_some())).then_some(200 - length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_initials_and_syllables_in_composition() {
        assert!(score("ㅈㄹ", "오름차순 정렬").is_some());
        assert!(score("ㅇㄹㅊㅅ", "오름차순 정렬").is_some());
        assert!(score("저", "정렬").is_some(), "still composing");
        assert!(score("저장", "정장").is_none(), "only the last syllable may grow");
        assert!(score("정", "저장").is_none(), "a closed syllable is what was meant");
        assert!(score("셀병합", "셀 병합").is_some(), "spaces do not matter");
        assert!(score("ㅎㅎ", "정렬").is_none());
    }

    #[test]
    fn better_matches_rank_higher() {
        let rank = |q: &str, a: &str, b: &str| score(q, a).unwrap() > score(q, b).unwrap();
        assert!(rank("저장", "저장", "저장 위치"));
        assert!(rank("저장", "저장 위치", "다른 이름으로 저장"));
        assert!(rank("이름", "다른 이름으로 저장", "새이름표"));
        assert!(rank("sum", "SUM", "SUMIF"));
        assert!(rank("sum", "SUMIF", "DSUM"));
        assert!(score("저장 다른", "다른 이름으로 저장").is_some(), "words in any order");
        assert!(score("저장 없음", "다른 이름으로 저장").is_none());
        assert_eq!(score("  ", "아무거나"), Some(0));
        assert!(score("긴 검색어", "짧").is_none());
    }
}
