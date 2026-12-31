//! Fuzzy matching, dmenu (`apanel pick`) stdin parsing, and default picker template.

use serde_json::{json, Value};

/// Case-insensitive subsequence fuzzy scorer.
/// Multi-word queries (space-separated) require every token to match.
/// Returns `None` if no match, or `Some(score)` (higher is better).
#[allow(dead_code)]
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let q = query.trim();
    if q.is_empty() {
        return Some(0);
    }
    let cand_chars: Vec<char> = candidate.chars().collect();
    let cand_lower: Vec<char> = cand_chars
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();

    let mut total = 0i32;
    for term in q.split_whitespace() {
        total += score_term(term, &cand_chars, &cand_lower)?;
    }
    Some(total)
}

#[allow(dead_code)]
fn score_term(term: &str, cand_orig: &[char], cand_lower: &[char]) -> Option<i32> {
    let q_chars: Vec<char> = term.chars().collect();
    let q_lower: Vec<char> = q_chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    if q_lower.is_empty() {
        return Some(0);
    }

    let mut qi = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;

    for (ci, &cl) in cand_lower.iter().enumerate() {
        if cl == q_lower[qi] {
            score += 10;
            if cand_orig[ci] == q_chars[qi] {
                score += 2;
            }
            if ci == 0 || is_sep(cand_orig[ci - 1]) {
                score += 12;
            }
            if let Some(prev) = prev_match {
                if ci == prev + 1 {
                    score += 15;
                } else {
                    score -= ((ci - prev - 1) as i32).min(8);
                }
            } else if ci == 0 {
                score += 8;
            }
            prev_match = Some(ci);
            qi += 1;
            if qi == q_lower.len() {
                // Slight preference for shorter candidates when score ties.
                score -= (cand_lower.len() as i32 / 4).min(12);
                return Some(score);
            }
        }
    }
    None
}

#[allow(dead_code)]
fn is_sep(c: char) -> bool {
    matches!(c, ' ' | '-' | '_' | '/' | '.' | ':' | '\t')
}

/// Parses `rofi -dmenu` lines on stdin.
/// Format per line: `label[\ticon[\tsub[\tid]]]`
pub fn parse_dmenu_lines(raw: &str) -> Vec<Value> {
    let mut items = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let label = parts.next().unwrap_or("").trim();
        if label.is_empty() {
            continue;
        }
        let icon = parts.next().unwrap_or("").trim();
        let sub = parts.next().unwrap_or("").trim();
        let id = parts.next().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(label);

        items.push(json!({
            "label": label,
            "icon": icon,
            "sub": sub,
            "id": id,
        }));
    }
    items
}

/// Generates the built-in TSX layout for `apanel pick`.
pub fn default_pick_tsx(prompt: &str, max_lines: usize, width: &str) -> String {
    let escaped_prompt = prompt.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r##"
import {{ Window, signal, theme, fuzzyFilter, print, close }} from "apanel";

export default function Pick(props) {{
  theme({{ pywal: true }});
  const query = signal("");

  const pickItem = (item) => {{
    print(item.id);
    close(0);
  }};

  return () => {{
    const filtered = fuzzyFilter(props.items ?? [], query(), ["label", "sub", "id"]);
    return (
      <Window kind="popup" name="pick" anchor="center" width="{width}" padding="16" gap={{10}} radius={{14}} dim={{0.35}}>
        <input
          var="query"
          value={{query()}}
          placeholder="{escaped_prompt}"
          autoFocus
          height={{40}}
          radius={{10}}
          onChange={{(e) => query(e.target.value)}}
        />
        <select
          items={{props.items ?? []}}
          filter={{query()}}
          fields="label,sub,id"
          max={{{max_lines}}}
          onSelect={{pickItem}}
        >
          {{(item, selected) => (
            <button
              id={{item.id}}
              selected={{selected}}
              bg="surface"
              hoverBg="border"
              selectedBg="accent/25"
              radius={{8}}
              padding="9,12"
              gap={{10}}
              onClick={{() => pickItem(item)}}
            >
              {{item.icon && <img src={{item.icon}} size={{22}} />}}
              <div style={{{{ display: "flex", flexDirection: "column", gap: 1, flexGrow: 1 }}}}>
                <span style={{{{ fontSize: 13, fontWeight: "600" }}}} ellipsize>{{item.label}}</span>
                {{item.sub && <span style={{{{ fontSize: 10, color: "muted" }}}} ellipsize>{{item.sub}}</span>}}
              </div>
            </button>
          )}}
        </select>
        {{filtered.length === 0 && (
          <div style={{{{ display: "flex", flexDirection: "row", gap: 8 }}}}>
            <span style={{{{ fontSize: 12, color: "muted", textAlign: "center", flexGrow: 1 }}}}>No matches</span>
          </div>
        )}}
        <div style={{{{ display: "flex", flexDirection: "row", gap: 8 }}}}>
          <span style={{{{ fontSize: 10, color: "muted", flexGrow: 1 }}}}>{{filtered.length}} item(s)</span>
          <span style={{{{ fontSize: 10, color: "muted", textAlign: "right" }}}}>↑↓ navigate · Enter pick · Esc cancel</span>
        </div>
      </Window>
    );
  }};
}}
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_ranks_prefix_and_word_boundaries_higher() {
        let s_exact = fuzzy_score("term", "Terminal").unwrap();
        let s_mid = fuzzy_score("term", "a_t_e_r_m").unwrap();
        assert!(s_exact > s_mid);
        assert!(fuzzy_score("web fox", "Firefox Web Browser").is_some());
        assert!(fuzzy_score("zzz", "Firefox").is_none());
    }

    #[test]
    fn parses_dmenu_tabs_with_optional_columns() {
        let items = parse_dmenu_lines("Firefox\tfirefox\tWeb Browser\tff\nSimple\n");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["label"], "Firefox");
        assert_eq!(items[0]["icon"], "firefox");
        assert_eq!(items[0]["sub"], "Web Browser");
        assert_eq!(items[0]["id"], "ff");
        assert_eq!(items[1]["label"], "Simple");
        assert_eq!(items[1]["id"], "Simple");
    }
}
