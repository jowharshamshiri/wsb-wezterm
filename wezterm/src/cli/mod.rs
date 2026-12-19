use anyhow::anyhow;
use clap::Parser;
use std::ffi::OsString;
use wezterm_client::client::Client;

mod activate_pane;
mod activate_pane_direction;
mod activate_tab;
mod adjust_pane_size;
mod get_layout;
mod get_pane_direction;
mod get_text;
mod kill_pane;
mod layout;
mod list;
mod list_clients;
mod move_pane_to_new_tab;
mod pane_end;
mod proxy;
mod relay;
mod rename_workspace;
mod resize_split;
mod resize_tab;
mod send_keys;
mod send_text;
mod set_layout;
mod set_tab_title;
mod set_tab_var;
mod set_window_title;
mod set_window_var;
mod spawn_command;
mod split_pane;
mod startup;
mod swap_panes;
mod tls_creds;
mod zoom_pane;

#[derive(Debug, Parser, Clone, Copy)]
enum CliOutputFormatKind {
    #[command(name = "table", about = "multi line space separated table")]
    Table,
    #[command(name = "json", about = "JSON format")]
    Json,
}

impl std::str::FromStr for CliOutputFormatKind {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<CliOutputFormatKind, Self::Err> {
        match s {
            "json" => Ok(CliOutputFormatKind::Json),
            "table" => Ok(CliOutputFormatKind::Table),
            _ => Err(anyhow::anyhow!("unknown output format")),
        }
    }
}

#[derive(Debug, Parser, Clone, Copy)]
struct CliOutputFormat {
    /// Controls the output format.
    /// "table" and "json" are possible formats.
    #[arg(long = "format", default_value = "table")]
    format: CliOutputFormatKind,
}

#[derive(Debug, Parser, Clone)]
pub struct CliCommand {
    /// Don't automatically start the server
    #[arg(long = "no-auto-start")]
    no_auto_start: bool,

    /// Prefer connecting to a background mux server.
    /// The default is to prefer connecting to a running
    /// wsb-wezterm gui instance
    #[arg(long = "prefer-mux")]
    prefer_mux: bool,

    /// When connecting to a gui instance, if you started the
    /// gui with `--class SOMETHING`, you should also pass
    /// that same value here in order for the client to find
    /// the correct gui instance.
    #[arg(long = "class")]
    class: Option<String>,

    #[command(subcommand)]
    sub: CliSubCommand,
}

#[derive(Debug, Parser, Clone)]
enum CliSubCommand {
    #[command(name = "list", about = "list windows, tabs and panes")]
    List(list::ListCommand),

    #[command(name = "list-clients", about = "list clients")]
    ListClients(list_clients::ListClientsCommand),

    #[command(name = "proxy", about = "start rpc proxy pipe")]
    Proxy(proxy::ProxyCommand),

    /// Relay a pane to another program over stdin and stdout: its screen
    /// as escape sequences, and keys, text, paste and mouse back as
    /// events, one JSON object per line.
    #[command(name = "relay", rename_all = "kebab")]
    Relay(relay::RelayCommand),

    #[command(name = "tlscreds", about = "obtain tls credentials")]
    TlsCreds(tls_creds::TlsCredsCommand),

    #[command(
        name = "move-pane-to-new-tab",
        rename_all = "kebab",
        about = "Move a pane into a new tab"
    )]
    MovePaneToNewTab(move_pane_to_new_tab::MovePaneToNewTab),

    #[command(
        name = "split-pane",
        rename_all = "kebab",
        trailing_var_arg = true,
        about = "split the current pane.
Outputs the pane-id for the newly created pane on success"
    )]
    SplitPane(split_pane::SplitPane),

    #[command(
        name = "spawn",
        trailing_var_arg = true,
        about = "Spawn a command into a new window or tab
Outputs the pane-id for the newly created pane on success"
    )]
    SpawnCommand(spawn_command::SpawnCommand),

    /// Send text to a pane as though it were pasted.
    /// If bracketed paste mode is enabled in the pane, then the
    /// text will be sent as a bracketed paste.
    #[command(name = "send-text", rename_all = "kebab")]
    SendText(send_text::SendText),

    /// Press keys in a pane, as typed on a keyboard: the terminal in the
    /// pane encodes them in the modes its program asked for.
    #[command(name = "send-keys", rename_all = "kebab")]
    SendKeys(send_keys::SendKeys),

    /// Retrieves the textual content of a pane and output it to stdout
    #[command(name = "get-text", rename_all = "kebab")]
    GetText(get_text::GetText),

    /// Print a tab's layout as JSON: its tree of splits, and where each pane
    /// is, how big, what runs in it, and which pane is focused and zoomed.
    #[command(name = "get-layout", rename_all = "kebab")]
    GetLayout(get_layout::GetLayout),

    /// Give a tab a whole layout, read as JSON from stdin, and print the
    /// layout it then has.
    #[command(name = "set-layout", rename_all = "kebab")]
    SetLayout(set_layout::SetLayout),

    /// Set the size of a split by the pane before its divider.
    #[command(name = "resize-split", rename_all = "kebab")]
    ResizeSplit(resize_split::ResizeSplit),

    /// Size a tab as a whole: the multiplexer shares the size out among its
    /// panes by the tab's layout. Prints {"sized_by_window":null} once the
    /// tab has the size; where a desktop window sizes the tab, prints the
    /// rule and each window as {"sized_by_window":"..."}, leaves the tab as
    /// it is, and exits with status 3.
    #[command(name = "resize-tab", rename_all = "kebab")]
    ResizeTab(resize_tab::ResizeTab),

    /// Print how a pane ended, as JSON: why the multiplexer closed it, and
    /// the client that asked, and how the program in it ended. Exits with
    /// status 3 when the multiplexer keeps no end of the pane: it runs and is
    /// not closing, or it ended before the ends the multiplexer keeps.
    #[command(name = "pane-end", rename_all = "kebab")]
    PaneEnd(pane_end::PaneEnd),

    /// Print where the multiplexer server's start-up is, as JSON:
    /// {"state":"starting"|"started"|"stopping","pane_id":N|null}, the pane
    /// id being the pane of the program the server was started with, once it
    /// opened it. Exits with status 3 when the multiplexer has no start-up of
    /// its own, such as the one a GUI runs.
    #[command(name = "startup", rename_all = "kebab")]
    Startup(startup::Startup),

    /// Swap two panes, each taking the other's place and size.
    #[command(name = "swap-panes", rename_all = "kebab")]
    SwapPanes(swap_panes::SwapPanes),

    /// Activate an adjacent pane in the specified direction.
    #[command(name = "activate-pane-direction", rename_all = "kebab")]
    ActivatePaneDirection(activate_pane_direction::ActivatePaneDirection),

    /// Determine the adjacent pane in the specified direction.
    ///
    /// Prints the pane id in that direction, or nothing if there
    /// is no pane in that direction.
    #[command(name = "get-pane-direction", rename_all = "kebab")]
    GetPaneDirection(get_pane_direction::GetPaneDirection),

    /// Kill a pane
    #[command(name = "kill-pane", rename_all = "kebab")]
    KillPane(kill_pane::KillPane),

    /// Activate (focus) a pane
    #[command(name = "activate-pane", rename_all = "kebab")]
    ActivatePane(activate_pane::ActivatePane),

    /// Move the divider of the nearest split around a pane that divides
    /// in a direction, by a number of cells that way
    #[command(name = "adjust-pane-size", rename_all = "kebab")]
    AdjustPaneSize(adjust_pane_size::CliAdjustPaneSize),

    /// Activate a tab
    #[command(name = "activate-tab", rename_all = "kebab")]
    ActivateTab(activate_tab::ActivateTab),

    /// Change the title of a tab
    #[command(name = "set-tab-title", rename_all = "kebab")]
    SetTabTitle(set_tab_title::SetTabTitle),

    /// Change the title of a window
    #[command(name = "set-window-title", rename_all = "kebab")]
    SetWindowTitle(set_window_title::SetWindowTitle),

    /// Set or remove a variable of a tab, which programs in its panes cannot change
    #[command(name = "set-tab-var", rename_all = "kebab")]
    SetTabVar(set_tab_var::SetTabVar),

    /// Set or remove a variable of a window, which programs in its panes cannot change
    #[command(name = "set-window-var", rename_all = "kebab")]
    SetWindowVar(set_window_var::SetWindowVar),

    /// Rename a workspace
    #[command(name = "rename-workspace", rename_all = "kebab")]
    RenameWorkspace(rename_workspace::RenameWorkspace),

    /// Zoom, unzoom, or toggle zoom state
    #[command(name = "zoom-pane", rename_all = "kebab")]
    ZoomPane(zoom_pane::ZoomPane),
}

async fn run_cli_async(opts: &crate::Opt, cli: CliCommand) -> anyhow::Result<()> {
    let mut ui = mux::connui::ConnectionUI::new_headless();
    let initial = true;

    let client = Client::new_default_unix_domain(
        initial,
        &mut ui,
        cli.no_auto_start,
        cli.prefer_mux,
        cli.class
            .as_deref()
            .unwrap_or(wezterm_gui_subcommands::DEFAULT_WINDOW_CLASS),
    )?;

    // A command says who it is, as a GUI and a relay do, so the server can
    // name it as the client that asked for what it did (`pane-end`). A proxy
    // carries another client's requests, and that client says who it is.
    if !matches!(cli.sub, CliSubCommand::Proxy(_)) {
        client
            .verify_version_compat(&ui, mux::client::ClientRole::Command)
            .await?;
    }

    match cli.sub {
        CliSubCommand::ListClients(cmd) => cmd.run(client).await,
        CliSubCommand::List(cmd) => cmd.run(client).await,
        CliSubCommand::MovePaneToNewTab(cmd) => cmd.run(client).await,
        CliSubCommand::SplitPane(cmd) => cmd.run(client).await,
        CliSubCommand::SendText(cmd) => cmd.run(client).await,
        CliSubCommand::GetText(cmd) => cmd.run(client).await,
        CliSubCommand::SendKeys(cmd) => cmd.run(client, &crate::init_config(opts)?).await,
        CliSubCommand::GetLayout(cmd) => cmd.run(client).await,
        CliSubCommand::SetLayout(cmd) => cmd.run(client).await,
        CliSubCommand::ResizeSplit(cmd) => cmd.run(client).await,
        CliSubCommand::ResizeTab(cmd) => cmd.run(client).await,
        CliSubCommand::PaneEnd(cmd) => cmd.run(client).await,
        CliSubCommand::Startup(cmd) => cmd.run(client).await,
        CliSubCommand::SwapPanes(cmd) => cmd.run(client).await,
        CliSubCommand::SpawnCommand(cmd) => cmd.run(client, &crate::init_config(opts)?).await,
        CliSubCommand::Proxy(cmd) => cmd.run(client, &crate::init_config(opts)?).await,
        CliSubCommand::Relay(_) => unreachable!("run_cli runs the relay on its own executor"),
        CliSubCommand::TlsCreds(cmd) => cmd.run(client).await,
        CliSubCommand::ActivatePaneDirection(cmd) => cmd.run(client).await,
        CliSubCommand::GetPaneDirection(cmd) => cmd.run(client).await,
        CliSubCommand::KillPane(cmd) => cmd.run(client).await,
        CliSubCommand::ActivatePane(cmd) => cmd.run(client).await,
        CliSubCommand::AdjustPaneSize(cmd) => cmd.run(client).await,
        CliSubCommand::ActivateTab(cmd) => cmd.run(client).await,
        CliSubCommand::SetTabTitle(cmd) => cmd.run(client).await,
        CliSubCommand::SetWindowTitle(cmd) => cmd.run(client).await,
        CliSubCommand::SetTabVar(cmd) => cmd.run(client).await,
        CliSubCommand::SetWindowVar(cmd) => cmd.run(client).await,
        CliSubCommand::RenameWorkspace(cmd) => cmd.run(client).await,
        CliSubCommand::ZoomPane(cmd) => cmd.run(client).await,
    }
}

pub fn run_cli(opts: &crate::Opt, cli: CliCommand) -> anyhow::Result<()> {
    if let CliSubCommand::Relay(cmd) = cli.sub {
        let class = cli
            .class
            .as_deref()
            .unwrap_or(wezterm_gui_subcommands::DEFAULT_WINDOW_CLASS);
        return match relay::run(opts, cli.prefer_mux, class, cmd) {
            Ok(()) => Ok(()),
            Err(err) => crate::terminate_with_error(err),
        };
    }
    let executor = promise::spawn::ScopedExecutor::new();
    match promise::spawn::block_on(executor.run(async move { run_cli_async(opts, cli).await })) {
        Ok(_) => Ok(()),
        Err(err) => crate::terminate_with_error(err),
    }
}

pub fn resolve_relative_cwd(cwd: Option<OsString>) -> anyhow::Result<Option<String>> {
    match cwd {
        None => Ok(None),
        Some(cwd) => Ok(Some(
            std::env::current_dir()?
                .join(cwd)
                .to_str()
                .ok_or_else(|| anyhow!("path is not representable as String"))?
                .to_string(),
        )),
    }
}
