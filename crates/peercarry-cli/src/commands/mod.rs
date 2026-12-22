//! CLI subcommand implementations.

mod admin;
mod entries;

pub(crate) use admin::{
    cmd_apps, cmd_download_dir, cmd_install_service, cmd_launch, cmd_peers, cmd_rename, cmd_serve,
    cmd_status,
};
pub(crate) use entries::{
    cmd_clear, cmd_dedupe, cmd_delete, cmd_list, cmd_pin, cmd_pull, cmd_push, cmd_search, cmd_send,
    cmd_thumb,
};
