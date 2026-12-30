//! Standing rules: instructions the streamer sets live to steer the bot,
//! for example "no spoilers" or "be nice to first time chatters".
//! The Rules tab in the UI edits this list. Empty state matters: the
//! screen reader must say "No standing rules set", not silence.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StandingRules {
    rules: Vec<String>,
}

impl StandingRules {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a rule. Blank rules are ignored, exact duplicates too.
    /// Returns true if the rule was added.
    pub fn add(&mut self, rule: impl Into<String>) -> bool {
        let rule = rule.into();
        let rule = rule.trim().to_string();
        if rule.is_empty() || self.rules.contains(&rule) {
            return false;
        }
        self.rules.push(rule);
        true
    }

    pub fn remove(&mut self, index: usize) -> Option<String> {
        if index < self.rules.len() {
            Some(self.rules.remove(index))
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.rules.clear();
    }

    pub fn list(&self) -> &[String] {
        &self.rules
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// What the UI announces for the list, empty state included.
    pub fn describe(&self) -> String {
        if self.rules.is_empty() {
            "No standing rules set.".to_string()
        } else if self.rules.len() == 1 {
            format!("1 standing rule: {}", self.rules[0])
        } else {
            format!("{} standing rules: {}", self.rules.len(), self.rules.join("; "))
        }
    }

    /// Rules formatted for a summary or answer prompt.
    pub fn prompt_block(&self) -> String {
        if self.rules.is_empty() {
            String::new()
        } else {
            let lines: Vec<String> = self
                .rules
                .iter()
                .map(|r| format!("- {r}"))
                .collect();
            format!("Standing rules from the streamer:\n{}", lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_state_is_announced() {
        let rules = StandingRules::new();
        assert!(rules.is_empty());
        assert_eq!(rules.describe(), "No standing rules set.");
        assert_eq!(rules.prompt_block(), "");
    }

    #[test]
    fn add_list_clear() {
        let mut rules = StandingRules::new();
        assert!(rules.add("No spoilers"));
        assert!(rules.add("Be nice to first time chatters"));
        assert_eq!(rules.len(), 2);
        assert_eq!(rules.list()[0], "No spoilers");
        rules.clear();
        assert!(rules.is_empty());
    }

    #[test]
    fn blank_and_duplicate_rules_ignored() {
        let mut rules = StandingRules::new();
        assert!(!rules.add("   "));
        assert!(rules.add("No spoilers"));
        assert!(!rules.add("No spoilers"));
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn remove_by_index() {
        let mut rules = StandingRules::new();
        rules.add("One");
        rules.add("Two");
        assert_eq!(rules.remove(0).unwrap(), "One");
        assert_eq!(rules.remove(5), None);
        assert_eq!(rules.list(), ["Two"]);
    }

    #[test]
    fn prompt_block_lists_rules() {
        let mut rules = StandingRules::new();
        rules.add("No spoilers");
        assert!(rules.prompt_block().contains("- No spoilers"));
    }
}
