//! The first run (spec 029): what an empty Graphs scope offers for a graph on this computer. One
//! prompt to paste into a coding agent, the one omnigraph.dev's onboarding gives, asking it also to
//! serve the graph and open it here. Studio runs nothing: the onboarding guide installs the CLI,
//! makes and serves the graph, registers it as a target and ends with `omnigraph studio`, whose
//! link Studio opens (spec 053), so the guide, not Studio, holds the steps and their commands.

/// What the person pastes into their coding agent.
pub const PROMPT: &str = "Read omnigraph.dev/onboarding.md and follow it to set up Omnigraph for \
                          me. Then serve the graph and open it in Omnigraph Studio, as its \"See \
                          the graph in Studio\" section says.";

#[cfg(test)]
mod tests {
    use super::*;

    /// The prompt is omnigraph.dev's onboarding prompt, and asks for the guide's Studio section,
    /// whose last step sends the link Studio opens.
    #[test]
    fn the_prompt_is_the_onboarding_prompt_and_ends_in_studio() {
        assert!(PROMPT.starts_with(
            "Read omnigraph.dev/onboarding.md and follow it to set up Omnigraph for me."
        ));
        assert!(PROMPT.contains("See the graph in Studio"));
    }
}
