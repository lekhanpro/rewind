//! Plugins, marketplaces and MCP servers: finding, checking, adding. See docs/design/hub.md, section 4.
//!
//! A plugin is only ever installed in two steps:
//!
//! ```no_run
//! # async fn example(places: rw_ext::Places) -> anyhow::Result<()> {
//! use rw_plugins::{Shop, Source, Yes};
//! let shop = Shop::open(&places.data)?;
//! let source = Source::parse("acme/deploy-tools", &places.project)?;
//! // Fetched into memory, nothing installed, nothing run.
//! let offer = shop.look(&source).await?;
//! println!("{}", offer.page().text());
//! // Exactly what was shown, with the answers of the user.
//! shop.accept(&offer, &Yes { on: true, hooks: true, ..Default::default() }, &places)?;
//! // At the start of a session, and after every change:
//! let active = shop.active(&places.project);
//! let folder = |(name, file): &(String, std::path::PathBuf)| {
//!     let plugin = name.split(':').next()?.to_string();
//!     Some((plugin, file.parent()?.to_path_buf()))
//! };
//! let mut workflows: Vec<_> = active.workflows.iter().filter_map(folder).collect();
//! workflows.dedup();
//! places.packs.set(active.packs, workflows);
//! # Ok(()) }
//! ```
//!
//! What a hostile plugin meets on its way in:
//!
//! - Addresses are checked before git sees them, and git may only speak https and ssh. See `source` and `git`.
//! - A repository is never checked out. Its files are read from its objects, so hooks, filters, submodules and links in
//!   it do nothing. Sizes and numbers are limited before anything is read. See `tree`.
//! - Its text is cleaned before it is printed, and shown with odd characters spelled out where every character counts.
//! - Its parts always have its name in front, and that name is plain ASCII.
//! - Hooks and servers are off until the user says yes to them, on a page that is made from what would really run. A
//!   change of any file takes that yes back. Files that were changed after it switch the plugin off.
//! - It cannot ask for the login or the secrets of another plugin or server, and neither can a server from anywhere else.
//!   Variables are filled in once, and a setting that would make a new one of them is refused, so the page names
//!   everything that a server is given.

mod disk;
mod git;
mod home;
mod manifest;
mod market;
pub mod mcp;
mod page;
mod shop;
mod source;
mod text;
mod tree;

pub use manifest::Setting;
pub use market::Listing;
pub use page::{Kind, Page, Part, Program};
pub use shop::{Active, FileChange, Info, MarketInfo, Offer, Shop, Yes};
pub use source::{GitAt, Source};
