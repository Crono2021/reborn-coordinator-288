//! Picks the parts of a bot's FAQ that matter for a message: sending all of it
//! every time would waste the free allowance of the AI service.

/// A FAQ up to this size always goes whole.
const WHOLE: usize = 2_500;
/// Most characters sent of a longer one.
const MOST: usize = 5_000;

/// Lowercase, without Spanish accents.
pub(super) fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Words that say something, cut to their first letters so that «subida»,
/// «subidas» and «subido» are the same one.
fn stems(s: &str) -> Vec<String> {
    const COMMON: [&str; 26] = [
        "como", "para", "pero", "esta", "este", "esto", "cual", "donde", "cuando", "porque",
        "tengo", "tiene", "puedo", "puede", "hace", "hacer", "algo", "todo", "solo", "bien",
        "gracias", "hola", "sobre", "desde", "quiero", "the",
    ];
    let mut out: Vec<String> = fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3 && !COMMON.contains(w))
        .map(|w| w.chars().take(5).collect())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Sections start at a `#` heading; without headings, at a blank line.
fn sections(faq: &str) -> Vec<String> {
    let headings = faq.lines().any(|l| l.starts_with('#'));
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for l in faq.lines() {
        let starts = if headings {
            l.starts_with('#')
        } else {
            l.trim().is_empty()
        };
        if starts && !cur.trim().is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(l);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// The text to send with `message`: everything if it is short, otherwise the
/// sections that share words with it, best first. Empty when none does.
pub fn relevant(faq: &str, message: &str) -> String {
    let faq = faq.trim();
    if faq.chars().count() <= WHOLE {
        return faq.to_string();
    }
    let wanted = stems(message);
    let mut scored: Vec<(usize, String)> = sections(faq)
        .into_iter()
        .filter_map(|s| {
            let title = stems(s.lines().next().unwrap_or(""));
            let all = stems(&s);
            let score: usize = wanted
                .iter()
                .map(|w| usize::from(all.contains(w)) + 2 * usize::from(title.contains(w)))
                .sum();
            (score > 0).then_some((score, s))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut out = String::new();
    let mut left = MOST;
    for (_, s) in scored {
        let text: String = s.trim().chars().take(left).collect();
        left -= text.chars().count();
        out.push_str(&text);
        out.push_str("\n\n");
        if left == 0 {
            break;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_faq_goes_whole() {
        assert_eq!(relevant("## Uno\nTexto\n", "nada que ver"), "## Uno\nTexto");
    }

    #[test]
    fn a_long_one_sends_only_what_matters() {
        let filler = "relleno ".repeat(300);
        let faq = format!(
            "## ¿Cómo pongo límite de subida?\nEn Ajustes.\n\n## Otra cosa\n{filler}\n\n## Instalación con Docker\nSigue la guía."
        );
        let r = relevant(&faq, "¿dónde limito las SUBIDAS?");
        assert!(r.contains("En Ajustes."), "{r}");
        assert!(!r.contains("relleno") && !r.contains("Docker"), "{r}");
        assert!(relevant(&faq, "instalacion en docker").contains("Sigue la guía."));
        assert_eq!(relevant(&faq, "jajaja qué crack"), "");
    }

    #[test]
    fn never_sends_more_than_the_limit() {
        let faq = format!("## Subida\n{}", "subida ".repeat(4_000));
        assert!(relevant(&faq, "subida").chars().count() <= MOST);
    }
}
