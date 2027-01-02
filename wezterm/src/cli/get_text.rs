use clap::Parser;
use mux::pane::PaneId;
use mux::renderable::RenderableDimensions;
use std::ops::Range;
use termwiz_funcs::lines_to_escapes;
use wezterm_client::client::Client;
use wezterm_term::{Line, ScrollbackOrVisibleRowIndex, StableRowIndex};

#[derive(Debug, Parser, Clone)]
pub struct GetText {
    /// Specify the target pane.
    /// The default is to use the current pane based on the
    /// environment variable WSB_WEZTERM_PANE.
    #[arg(long)]
    pane_id: Option<PaneId>,

    /// The starting line number.
    /// 0 is the first line of terminal screen.
    /// Negative numbers proceed backwards into the scrollback.
    /// The default value is unspecified is 0, the first line of
    /// the terminal screen.
    #[arg(long, allow_hyphen_values = true)]
    start_line: Option<ScrollbackOrVisibleRowIndex>,

    /// The ending line number.
    /// 0 is the first line of terminal screen.
    /// Negative numbers proceed backwards into the scrollback.
    /// The default value if unspecified is the bottom of the
    /// the terminal screen.
    #[arg(long, allow_hyphen_values = true)]
    end_line: Option<ScrollbackOrVisibleRowIndex>,

    /// Include escape sequences that color and style the text.
    /// If omitted, unattributed text will be returned.
    #[arg(long)]
    escapes: bool,
}

/// The rows from `start_line` to `end_line`, both included, counted from the top
/// of the screen: the screen's own by default. Only rows the pane has: the range
/// stops at the first row of the scrollback and the last of the screen, and is
/// empty when it holds none of them.
fn rows(
    dimensions: &RenderableDimensions,
    start_line: Option<ScrollbackOrVisibleRowIndex>,
    end_line: Option<ScrollbackOrVisibleRowIndex>,
) -> Range<StableRowIndex> {
    let row = |line: ScrollbackOrVisibleRowIndex| {
        (dimensions.physical_top + line as StableRowIndex).max(dimensions.scrollback_top)
    };
    let bottom = dimensions.physical_top + dimensions.viewport_rows as StableRowIndex;
    let start = start_line.map_or(dimensions.physical_top, row);
    let end = end_line.map_or(bottom, |line| (row(line) + 1).min(bottom));
    start..end.max(start)
}

/// The pane's lines in the rows that `rows` says.
pub async fn lines(
    client: &Client,
    pane_id: PaneId,
    start_line: Option<ScrollbackOrVisibleRowIndex>,
    end_line: Option<ScrollbackOrVisibleRowIndex>,
) -> anyhow::Result<Vec<Line>> {
    let info = client
        .get_dimensions(codec::GetPaneRenderableDimensions { pane_id })
        .await?;
    let rows = rows(&info.dimensions, start_line, end_line);
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let lines = client
        .get_lines(codec::GetLines {
            pane_id,
            lines: vec![rows.clone()],
        })
        .await?;
    // A pane made smaller since it said its dimensions may no longer have the
    // last of the rows: the multiplexer gives others from above in their place.
    Ok(lines
        .lines
        .extract_data()
        .0
        .into_iter()
        .filter(|(row, _)| rows.contains(row))
        .map(|(_, line)| line)
        .collect())
}

impl GetText {
    pub async fn run(self, client: Client) -> anyhow::Result<()> {
        let pane_id = client.resolve_pane_id(self.pane_id).await?;
        let lines = lines(&client, pane_id, self.start_line, self.end_line).await?;
        if lines.is_empty() {
            return Ok(());
        }

        if self.escapes {
            println!("{}", lines_to_escapes(lines)?);
        } else {
            lines.iter().for_each(|line| println!("{}", line.as_str()));
        }
        Ok(())
    }
}
