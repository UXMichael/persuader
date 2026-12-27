//! Words of a query, as a supplement to the search by meaning ([`crate::context::embeddings`]).
//!
//! Embeddings find what means the same, but hardly tell apart names, numbers and error codes:
//! nothing in `ORA-01555` means anything to them. So a passage also counts as similar when it
//! contains the words of the query, the rarer the better. The words of a passage are scored with
//! BM25, each on its own, and added up as squares: otherwise the common words of a question
//! outweigh the one that matters. [`blend`] joins that with the similarity.
//!
//! The database of the documents and notes scores its passages itself, in the same way
//! (`Found::words` in `persuader-knowledge`); [`scores`] does it for texts in memory.

/// Most words of a query that are looked for; a message may be long.
const MAX_WORDS: usize = 12;
/// Share of the distance to a perfect match that words can make up for. Chosen by measuring
/// searches in persuader's own documentation with a real model: questions with a rare word found
/// its passage among the first five in 72 % of the cases instead of 15 %, and questions in other
/// words than the text as often as before.
const WEIGHT: f32 = 0.7;
/// The usual parameters of BM25, also those of LanceDB.
const K1: f32 = 1.2;
const B: f32 = 0.75;
/// In a smaller collection a word is no less common for being in only one passage.
const MIN_PASSAGES: usize = 20;

/// The words of a text as the database splits it.
fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

/// The different words of `query` in lowercase. Of a long one those that look like names or
/// numbers, then the longest.
pub fn words(query: &str) -> Vec<String> {
    let mut words: Vec<(bool, String)> = Vec::new();
    for word in split(query).filter(|word| word.chars().nth(1).is_some()) {
        let special = word.contains(|c: char| c.is_numeric())
            || word.chars().skip(1).any(|c| c.is_uppercase());
        let word = word.to_lowercase();
        if !words.iter().any(|(_, known)| *known == word) {
            words.push((special, word));
        }
    }
    if words.len() > MAX_WORDS {
        words.sort_by_key(|(special, word)| std::cmp::Reverse((*special, word.chars().count())));
        words.truncate(MAX_WORDS);
    }
    words.into_iter().map(|(_, word)| word).collect()
}

/// How rare a word is that `with` of `passages` passages contain.
fn rarity(passages: usize, with: usize) -> f32 {
    let (passages, with) = (passages as f32, with as f32);
    (1.0 + (passages - with + 0.5) / (with + 0.5)).ln()
}

/// How well each of `texts` matches `words` (see [`words`]): the sum of the squared BM25 scores.
pub fn scores<'a>(words: &[String], texts: impl Iterator<Item = &'a str>) -> Vec<f32> {
    let mut lengths = Vec::new();
    // (text, word, how often)
    let mut found: Vec<(usize, usize, u32)> = Vec::new();
    let mut with = vec![0; words.len()];
    for (index, text) in texts.enumerate() {
        let mut counts = vec![0; words.len()];
        let mut length = 0;
        for candidate in split(text) {
            length += 1;
            if let Some(word) = words.iter().position(|word| same(candidate, word)) {
                counts[word] += 1;
            }
        }
        lengths.push(length as f32);
        for (word, count) in counts
            .into_iter()
            .enumerate()
            .filter(|(_, count)| *count > 0)
        {
            with[word] += 1;
            found.push((index, word, count));
        }
    }
    let average = (lengths.iter().sum::<f32>() / lengths.len().max(1) as f32).max(1.0);
    let mut scores = vec![0.0; lengths.len()];
    for (index, word, count) in found {
        let count = count as f32;
        let norm = K1 * (1.0 - B + B * lengths[index] / average);
        let score = rarity(lengths.len(), with[word]) * (K1 + 1.0) * count / (count + norm);
        scores[index] += score * score;
    }
    scores
}

/// Whether `word` is `lower` when written in lowercase.
fn same(word: &str, lower: &str) -> bool {
    if word.is_ascii() {
        return word.eq_ignore_ascii_case(lower);
    }
    word.chars().flat_map(char::to_lowercase).eq(lower.chars())
}

/// The score of a passage from its `similarity` to the query (cosine) and its score for the
/// `words`, in a collection of `passages`. Without matching words it is the similarity.
pub fn blend(similarity: f32, words: f32, passages: usize) -> f32 {
    let rarest = rarity(passages.max(MIN_PASSAGES), 1);
    let share = words / (words + rarest * rarest);
    similarity + (1.0 - similarity) * WEIGHT * share
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_queries_keep_names_and_numbers() {
        assert_eq!(
            words("Why ORA-01555, why? a größe"),
            ["why", "ora", "01555", "größe"]
        );
        let long = format!(
            "{} see parseConfig in 4711 or it",
            "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor"
        );
        let words = words(&long);
        assert_eq!(words.len(), MAX_WORDS);
        assert_eq!(words[..3], ["parseconfig", "4711", "consectetur"]);
        assert!(!words.contains(&"do".to_string()));
    }

    #[test]
    fn a_rare_word_counts_more_than_many_common_ones() {
        let mut texts = vec!["please tell me about the project"; 30];
        texts.push("Fehler GRÖSSE_X42 im project");
        let query = words("please tell me about größe_x42 in the project");
        let scores = scores(&query, texts.iter().copied());
        assert_eq!(scores.len(), 31);
        assert!(scores[30] > 5.0 * scores[0], "{scores:?}");
        assert!(scores[0] > 0.0);
        assert!(super::scores(&query, std::iter::empty()).is_empty());
    }

    #[test]
    fn blending_keeps_the_scale_of_the_similarity() {
        assert_eq!(blend(0.4, 0.0, 100), 0.4);
        let unique = rarity(100, 1).powi(2);
        let score = blend(0.1, unique, 100);
        assert!(score > 0.35 && score < 0.5, "{score}");
        assert!(blend(0.9, 100.0 * unique, 100) < 1.0);
        // A word in one of three notes says little.
        assert!(blend(0.1, rarity(3, 1).powi(2), 3) < 0.2);
    }
}
