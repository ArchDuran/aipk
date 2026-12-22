//! Lexical retrieval over claims without an LLM or network (docs/v2/ARCHITECTURE.md §7.3, E2-01).
//!
//! BM25 over `text + why + do_instead + topics` (topics count double). Tokens are lowercased,
//! split on anything that is not a letter or digit, stop words are dropped and each token is
//! stemmed by script: Cyrillic with the Russian Snowball stemmer, everything else with English.
//! Synonyms (`topics.yaml` of a template: `kafka: [кафка, брокер]`) are folded into one
//! canonical term at index and query time, so «кафку» finds a claim about Kafka.
//!
//! The index is serialized into the `INDX` package section with `postcard`.

use rust_stemmers::{Algorithm, Stemmer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use crate::model::Claim;

const K1: f32 = 1.2;
const B: f32 = 0.75;
const TOPIC_WEIGHT: u16 = 2;
/// Bumped when the on-disk layout or tokenization changes; old indexes are rebuilt.
pub const INDEX_VERSION: u16 = 1;

const STOP_RU: &[&str] = &[
    "и",
    "в",
    "во",
    "не",
    "что",
    "он",
    "на",
    "я",
    "с",
    "со",
    "как",
    "а",
    "то",
    "все",
    "она",
    "так",
    "его",
    "но",
    "да",
    "ты",
    "к",
    "у",
    "же",
    "вы",
    "за",
    "бы",
    "по",
    "только",
    "ее",
    "её",
    "мне",
    "было",
    "вот",
    "от",
    "меня",
    "еще",
    "ещё",
    "нет",
    "о",
    "из",
    "ему",
    "теперь",
    "когда",
    "даже",
    "ну",
    "вдруг",
    "ли",
    "если",
    "уже",
    "или",
    "ни",
    "быть",
    "был",
    "него",
    "до",
    "вас",
    "нибудь",
    "опять",
    "уж",
    "вам",
    "ведь",
    "там",
    "потом",
    "себя",
    "ничего",
    "ей",
    "может",
    "они",
    "тут",
    "где",
    "есть",
    "надо",
    "ней",
    "для",
    "мы",
    "тебя",
    "их",
    "чем",
    "была",
    "сам",
    "чтоб",
    "без",
    "будто",
    "чего",
    "раз",
    "тоже",
    "себе",
    "под",
    "будет",
    "ж",
    "тогда",
    "кто",
    "этот",
    "того",
    "потому",
    "этого",
    "какой",
    "совсем",
    "ним",
    "здесь",
    "этом",
    "один",
    "почти",
    "мой",
    "тем",
    "чтобы",
    "нее",
    "сейчас",
    "были",
    "куда",
    "зачем",
    "всех",
    "никогда",
    "можно",
    "при",
    "наконец",
    "два",
    "об",
    "другой",
    "хоть",
    "после",
    "над",
    "больше",
    "тот",
    "через",
    "эти",
    "нас",
    "про",
    "всего",
    "них",
    "какая",
    "много",
    "разве",
    "три",
    "эту",
    "моя",
    "впрочем",
    "хорошо",
    "свою",
    "этой",
    "перед",
    "иногда",
    "лучше",
    "чуть",
    "том",
    "нельзя",
    "такой",
    "им",
    "более",
    "всегда",
    "конечно",
    "всю",
    "между",
    "это",
];
const STOP_EN: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it",
    "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these",
    "they", "this", "to", "was", "will", "with", "do", "does", "how", "what", "when", "where",
    "which", "who", "why", "can", "i", "we", "you", "my", "our", "your", "should", "up", "from",
    "has", "have", "me", "us",
];

/// Splits, lowercases, drops stop words and stems. Deterministic and allocation-light.
pub struct Analyzer {
    ru: Stemmer,
    en: Stemmer,
    stop: std::collections::HashSet<&'static str>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self {
            ru: Stemmer::create(Algorithm::Russian),
            en: Stemmer::create(Algorithm::English),
            stop: STOP_RU.iter().chain(STOP_EN).copied().collect(),
        }
    }
}

impl Analyzer {
    pub fn tokens(&self, text: &str) -> Vec<String> {
        let lower = text.to_lowercase().replace('ё', "е");
        lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty() && !self.stop.contains(w))
            .map(|w| {
                if w.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) {
                    self.ru.stem(w).into_owned()
                } else if w.chars().all(|c| c.is_ascii_digit()) {
                    w.to_string()
                } else {
                    self.en.stem(w).into_owned()
                }
            })
            .collect()
    }
}

/// Synonym groups: every word of a group maps to the group's canonical (first) term, stemmed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Synonyms {
    map: BTreeMap<String, String>,
}

impl Synonyms {
    /// `topics.yaml`: `canonical: [synonym, ...]`.
    pub fn from_yaml(text: &str, analyzer: &Analyzer) -> Result<Self, String> {
        let groups: BTreeMap<String, Vec<String>> =
            serde_yaml_ng::from_str(text).map_err(|e| format!("topics.yaml: {e}"))?;
        let mut s = Synonyms::default();
        for (canon, syns) in &groups {
            s.add_group(canon, syns, analyzer);
        }
        Ok(s)
    }

    pub fn add_group(&mut self, canonical: &str, synonyms: &[String], analyzer: &Analyzer) {
        let Some(target) = analyzer.tokens(canonical).into_iter().next() else {
            return;
        };
        for syn in synonyms {
            // Single-word synonyms only; a multi-word synonym maps its first token.
            if let Some(t) = analyzer.tokens(syn).into_iter().next() {
                if t != target {
                    self.map.insert(t, target.clone());
                }
            }
        }
    }

    fn fold(&self, token: String) -> String {
        match self.map.get(&token) {
            Some(c) => c.clone(),
            None => token,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Posting {
    doc: u32,
    tf: u16,
}

/// BM25 index over a list of claims. Documents are identified by their position in the list
/// given to [`Index::build`] and by claim id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Index {
    version: u16,
    ids: Vec<String>,
    lens: Vec<u32>,
    avg_len: f32,
    terms: BTreeMap<String, Vec<Posting>>,
    synonyms: Synonyms,
}

/// One search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Position in the claims list the index was built from.
    pub doc: usize,
    pub id: String,
    pub score: f32,
    /// Distinct query terms that matched.
    pub matched: usize,
}

impl Index {
    pub fn build(claims: &[Claim], synonyms: Synonyms, analyzer: &Analyzer) -> Self {
        let mut terms: BTreeMap<String, Vec<Posting>> = BTreeMap::new();
        let mut lens = Vec::with_capacity(claims.len());
        for (doc, c) in claims.iter().enumerate() {
            let mut tf: HashMap<String, u16> = HashMap::new();
            let mut len = 0u32;
            let mut count = |text: &str, weight: u16| {
                for t in analyzer.tokens(text) {
                    *tf.entry(synonyms.fold(t)).or_default() += weight;
                    len += weight as u32;
                }
            };
            count(&c.text, 1);
            for f in [&c.why, &c.do_instead, &c.condition].into_iter().flatten() {
                count(f, 1);
            }
            for t in &c.topics {
                count(t, TOPIC_WEIGHT);
            }
            lens.push(len);
            let mut tf: Vec<_> = tf.into_iter().collect();
            tf.sort();
            for (term, n) in tf {
                terms.entry(term).or_default().push(Posting {
                    doc: doc as u32,
                    tf: n,
                });
            }
        }
        let avg_len = if lens.is_empty() {
            0.0
        } else {
            lens.iter().sum::<u32>() as f32 / lens.len() as f32
        };
        Index {
            version: INDEX_VERSION,
            ids: claims.iter().map(|c| c.id.clone()).collect(),
            lens,
            avg_len,
            terms,
            synonyms,
        }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Query terms after analysis and synonym folding, de-duplicated, in query order.
    pub fn query_terms(&self, query: &str, analyzer: &Analyzer) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in analyzer.tokens(query) {
            let t = self.synonyms.fold(t);
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    /// Top `k` claims by BM25, best first; ties broken by document order (stable output).
    pub fn search(&self, query: &str, k: usize, analyzer: &Analyzer) -> Vec<Hit> {
        let n = self.ids.len() as f32;
        let mut scores: HashMap<u32, (f32, usize)> = HashMap::new();
        for term in self.query_terms(query, analyzer) {
            let Some(postings) = self.terms.get(&term) else {
                continue;
            };
            let df = postings.len() as f32;
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
            for p in postings {
                let tf = p.tf as f32;
                let norm = 1.0 - B + B * self.lens[p.doc as usize] as f32 / self.avg_len.max(1.0);
                let s = idf * tf * (K1 + 1.0) / (tf + K1 * norm);
                let e = scores.entry(p.doc).or_default();
                e.0 += s;
                e.1 += 1;
            }
        }
        let mut hits: Vec<Hit> = scores
            .into_iter()
            .map(|(doc, (score, matched))| Hit {
                doc: doc as usize,
                id: self.ids[doc as usize].clone(),
                score,
                matched,
            })
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.doc.cmp(&b.doc)));
        hits.truncate(k);
        hits
    }

    /// Bytes for the `INDX` section.
    pub fn to_bytes(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("index serializes")
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let idx: Index =
            postcard::from_bytes(bytes).map_err(|e| format!("INDX section is corrupt: {e}"))?;
        if idx.version != INDEX_VERSION {
            return Err(format!(
                "INDX version {} is not supported (expected {INDEX_VERSION}); rebuild the package",
                idx.version
            ));
        }
        Ok(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ClaimType, Status, Visibility};

    fn claim(i: usize, text: &str, topics: &[&str]) -> Claim {
        Claim {
            id: format!("clm_{:026}", i),
            kind: ClaimType::Fact,
            text: text.into(),
            why: None,
            do_instead: None,
            condition: None,
            topics: topics.iter().map(|s| s.to_string()).collect(),
            severity: None,
            sources: vec![],
            status: Status::Canonical,
            visibility: Visibility::Team,
            layer: None,
            owner: None,
            anchors: vec![],
            review_by: None,
            confidence: None,
            audit: vec![],
        }
    }

    fn corpus() -> Vec<Claim> {
        vec![
            claim(
                0,
                "Днём кафку не трогаем, биллинг ляжет минут на 20.",
                &["kafka", "restart"],
            ),
            claim(
                1,
                "Бэкапы постгреса идут в 03:00 через wal-g.",
                &["postgres", "backup"],
            ),
            claim(
                2,
                "Никогда не делай VACUUM FULL на orders в проде.",
                &["postgres", "vacuum"],
            ),
            claim(3, "Логи в Loki хранятся 14 дней.", &["logs"]),
            claim(
                4,
                "Helm upgrade without --atomic left us without ingress.",
                &["helm", "ingress-nginx"],
            ),
        ]
    }

    #[test]
    fn russian_and_english_stemming() {
        let a = Analyzer::default();
        assert_eq!(a.tokens("кафку"), a.tokens("кафка"));
        assert_eq!(a.tokens("бэкапы"), a.tokens("бэкап"));
        assert_eq!(a.tokens("restarting"), a.tokens("restart"));
        assert_eq!(a.tokens("и не на the of"), Vec::<String>::new());
        assert_eq!(a.tokens("pg-replica-2"), vec!["pg", "replica", "2"]);
        assert_eq!(a.tokens("ЁЛКА"), a.tokens("елка"));
    }

    #[test]
    fn finds_by_inflected_russian() {
        let a = Analyzer::default();
        let idx = Index::build(&corpus(), Synonyms::default(), &a);
        assert_eq!(idx.search("можно рестартнуть кафку днём?", 3, &a)[0].doc, 0);
        assert_eq!(idx.search("где бэкапы", 3, &a)[0].doc, 1);
        assert_eq!(idx.search("vacuum orders", 3, &a)[0].doc, 2);
        assert!(idx.search("совершенно другое", 3, &a).is_empty());
    }

    #[test]
    fn synonyms_fold_to_one_term() {
        let a = Analyzer::default();
        let syn = Synonyms::from_yaml(
            "kafka: [кафка, брокер]\npostgres: [постгрес, pg, postgresql]\n",
            &a,
        )
        .unwrap();
        let idx = Index::build(&corpus(), syn, &a);
        // the claim says «кафку», the query says "kafka" and «брокеры»
        assert_eq!(idx.search("kafka", 1, &a)[0].doc, 0);
        assert_eq!(idx.search("перезапуск брокеров", 1, &a)[0].doc, 0);
        let hits = idx.search("pg backup", 2, &a);
        assert_eq!(hits[0].doc, 1);
        assert_eq!(hits[0].matched, 2);
    }

    #[test]
    fn topics_weigh_more_than_text() {
        let a = Analyzer::default();
        let claims = vec![
            claim(0, "redis mentioned once in passing", &[]),
            claim(1, "sessions live here", &["redis"]),
        ];
        let idx = Index::build(&claims, Synonyms::default(), &a);
        assert_eq!(idx.search("redis", 2, &a)[0].doc, 1);
    }

    #[test]
    fn serializes_round_trip_and_rejects_garbage() {
        let a = Analyzer::default();
        let idx = Index::build(&corpus(), Synonyms::default(), &a);
        let back = Index::from_bytes(&idx.to_bytes()).unwrap();
        assert_eq!(back.search("кафка", 1, &a), idx.search("кафка", 1, &a));
        assert!(Index::from_bytes(b"\xff\xff\xff").is_err());
    }

    #[test]
    fn empty_index() {
        let a = Analyzer::default();
        let idx = Index::build(&[], Synonyms::default(), &a);
        assert!(idx.is_empty());
        assert!(idx.search("kafka", 5, &a).is_empty());
    }

    /// Done-when of E2-01: search over 10 000 claims < 20 ms.
    #[test]
    fn search_10k_claims_under_20ms() {
        let a = Analyzer::default();
        let words = [
            "kafka",
            "postgres",
            "redis",
            "deploy",
            "billing",
            "orders",
            "ingress",
            "terraform",
            "vault",
            "loki",
            "кластер",
            "диск",
            "бэкап",
            "реплика",
            "сертификат",
            "миграция",
            "дежурство",
            "алерт",
            "нода",
            "под",
        ];
        let claims: Vec<Claim> = (0..10_000)
            .map(|i| {
                let text: Vec<&str> = (0..14)
                    .map(|j| words[(i * 7 + j * 13 + i / 3) % words.len()])
                    .collect();
                claim(i, &text.join(" "), &[words[i % words.len()]])
            })
            .collect();
        let idx = Index::build(&claims, Synonyms::default(), &a);
        let queries = [
            "kafka restart billing",
            "бэкап реплики postgres",
            "ingress сертификат",
            "диск на ноде",
            "vault loki terraform deploy",
        ];
        // warm up; each query's time is its best of five runs (other tests share the CPU and a
        // scheduler pause is not the search), and the budget holds for the slowest query
        idx.search(queries[0], 10, &a);
        let mut worst = std::time::Duration::ZERO;
        for q in queries {
            let mut best = std::time::Duration::MAX;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                let hits = idx.search(q, 10, &a);
                best = best.min(t.elapsed());
                assert!(!hits.is_empty());
            }
            worst = worst.max(best);
        }
        // the 20 ms budget is for release builds; an unoptimised `cargo test` on a shared CI box
        // only guards against an order-of-magnitude regression
        let budget = if cfg!(debug_assertions) { 200 } else { 20 };
        assert!(
            worst.as_millis() < budget,
            "slowest search took {worst:?} (budget {budget} ms)"
        );
    }
}
