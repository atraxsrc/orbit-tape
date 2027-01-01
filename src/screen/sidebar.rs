use self::tickers_table::TickersTable;
use crate::{
    TooltipPosition,
    style::{Icon, icon_text},
    widget::button_with_tooltip,
};
use data::sidebar;

use iced::{
    Alignment, Element, Subscription, Task,
    widget::responsive,
    widget::{column, row, space},
};
use rustc_hash::FxHashMap;

pub mod tickers_table;
pub mod watchlist;

#[derive(Debug, Clone)]
pub enum Message {
    ToggleSidebarMenu(Option<sidebar::Menu>),
    SetSidebarPosition(sidebar::Position),
    TickersTable(self::tickers_table::Message),
    ToggleWatchlist,
    Watchlist(self::watchlist::Message),
    /// A list change from a watchlist pane, whose clicks go to this link
    /// group. The pane handled its own edit mode and search already.
    PaneWatchlist(
        self::watchlist::Message,
        Option<data::layout::pane::LinkGroup>,
    ),
}

pub struct Sidebar {
    pub state: data::Sidebar,
    pub tickers_table: TickersTable,
    /// The panel's edit mode and search (each pane keeps its own).
    watchlist_view: watchlist::ViewState,
}

pub enum Action {
    TickerSelected(
        exchange::TickerInfo,
        Option<data::layout::pane::ContentKind>,
    ),
    ErrorOccurred(data::InternalError),
    MenuChanged(Option<sidebar::Menu>),
    /// A ticker clicked in the watchlist, for the panes of this link group
    /// (none: the focused chart).
    WatchlistSelected(exchange::TickerInfo, Option<data::layout::pane::LinkGroup>),
    /// The watchlist or the favorites changed: save the state now, so the
    /// change survives the app being killed instead of closed.
    Persist,
}

impl Sidebar {
    pub fn new(
        sidebar_state: &data::Sidebar,
        cache_market_metadata: bool,
        handles: exchange::adapter::AdapterHandles,
    ) -> (Self, Task<Message>) {
        let metadata = data::MarketMetadata::with_cache_enabled(cache_market_metadata);

        let (tickers_table, initial_fetch) =
            if let Some(settings) = sidebar_state.tickers_table.as_ref() {
                TickersTable::new_with_settings(settings, handles.clone(), metadata)
            } else {
                TickersTable::new(handles, metadata)
            };

        let mut state = sidebar_state.clone();
        state.watchlist.sync(&tickers_table.favorited_tickers);

        (
            Self {
                state,
                tickers_table,
                watchlist_view: watchlist::ViewState::default(),
            },
            initial_fetch.map(Message::TickersTable),
        )
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Action>) {
        match message {
            Message::ToggleSidebarMenu(menu) => {
                let new_menu = menu.filter(|&m| !self.is_menu_active(m));
                self.set_menu(new_menu);
                return (Task::none(), Some(Action::MenuChanged(new_menu)));
            }
            Message::SetSidebarPosition(position) => {
                self.state.position = position;
            }
            Message::ToggleWatchlist => {
                let watchlist = &mut self.state.watchlist;
                watchlist.open = !watchlist.open;
                self.watchlist_view.reset();
                if watchlist.open {
                    // Fresh prices now rather than at the next 5 minute tick.
                    return self.update(Message::TickersTable(tickers_table::Message::FetchStats));
                }
            }
            Message::Watchlist(msg) => {
                return match self.watchlist_view.update(&msg) {
                    watchlist::Outcome::Done => (Task::none(), None),
                    watchlist::Outcome::Focus(id) => (iced::widget::operation::focus(id), None),
                    watchlist::Outcome::Persist => (Task::none(), Some(Action::Persist)),
                    watchlist::Outcome::Shared => {
                        let group = self.state.watchlist.link_group;
                        self.apply_watchlist(msg, group)
                    }
                };
            }
            Message::PaneWatchlist(msg, group) => {
                // A pane leaving edit mode: keep its renames.
                if matches!(msg, watchlist::Message::ToggleEdit) {
                    return (Task::none(), Some(Action::Persist));
                }
                return self.apply_watchlist(msg, group);
            }
            Message::TickersTable(msg) => {
                let action = self.tickers_table.update(msg);
                // Starring or unstarring in the table changes the watchlist.
                let changed = self
                    .state
                    .watchlist
                    .sync(&self.tickers_table.favorited_tickers);

                match action {
                    Some(tickers_table::Action::TickerSelected(ticker_info, content)) => {
                        return (
                            Task::none(),
                            Some(Action::TickerSelected(ticker_info, content)),
                        );
                    }
                    Some(tickers_table::Action::Fetch(task)) => {
                        return (task.map(Message::TickersTable), None);
                    }
                    Some(tickers_table::Action::ErrorOccurred(error)) => {
                        return (Task::none(), Some(Action::ErrorOccurred(error)));
                    }
                    Some(tickers_table::Action::FocusWidget(id)) => {
                        return (iced::widget::operation::focus(id), None);
                    }
                    None if changed => return (Task::none(), Some(Action::Persist)),
                    None => {}
                }
            }
        }

        (Task::none(), None)
    }

    /// A change to the one shared list, from the panel or a pane. Clicked
    /// tickers go to `group`. Saves right away after discrete changes.
    fn apply_watchlist(
        &mut self,
        message: watchlist::Message,
        group: Option<data::layout::pane::LinkGroup>,
    ) -> (Task<Message>, Option<Action>) {
        let saves_now = message.saves_now();
        let before = self.state.watchlist.clone();
        let (task, action) = self.update_watchlist(message, group);
        if action.is_none() && saves_now && self.state.watchlist != before {
            return (task, Some(Action::Persist));
        }
        (task, action)
    }

    fn update_watchlist(
        &mut self,
        message: watchlist::Message,
        group: Option<data::layout::pane::LinkGroup>,
    ) -> (Task<Message>, Option<Action>) {
        let list = &mut self.state.watchlist;
        match message {
            watchlist::Message::Select(ticker) => {
                if let Some(info) = self.tickers_table.ticker_info(&ticker) {
                    return (Task::none(), Some(Action::WatchlistSelected(info, group)));
                }
            }
            watchlist::Message::ToggleSection(index) => {
                list.toggle_collapsed(index);
            }
            watchlist::Message::AddTicker(ticker, section) => {
                if !self.tickers_table.favorited_tickers.contains(&ticker) {
                    // Starring syncs the list, which puts it in the last section.
                    let _ = self.update(Message::TickersTable(
                        tickers_table::Message::FavoriteTicker(ticker),
                    ));
                }
                self.state.watchlist.place(ticker, section);
                return (Task::none(), Some(Action::Persist));
            }
            // Handled by each view (`watchlist::ViewState`).
            watchlist::Message::ToggleEdit
            | watchlist::Message::OpenSearch(_)
            | watchlist::Message::CloseSearch
            | watchlist::Message::SearchInput(_)
            | watchlist::Message::SearchSection(_) => {}
            watchlist::Message::MoveTicker(ticker, direction) => {
                list.move_ticker(ticker, direction);
            }
            watchlist::Message::MoveSection(index, direction) => {
                list.move_section(index, direction);
            }
            watchlist::Message::RenameSection(index, name) => {
                list.rename_section(index, name);
            }
            watchlist::Message::AddSection => list.add_section(),
            watchlist::Message::SetLinkGroup(group) => list.link_group = group,
            watchlist::Message::SortBy(column) => list.cycle_sort(column),
            watchlist::Message::DragSection(crate::widget::column_drag::DragEvent::Dropped {
                index,
                target_index,
            }) => {
                list.drop_section(index, target_index);
            }
            watchlist::Message::DragSection(_) => {}
            watchlist::Message::SetSectionColor(index, color) => {
                list.set_section_color(index, color);
            }
            watchlist::Message::ResizeColumn(index, dx) => {
                list.resize_column(index, dx);
            }
            watchlist::Message::Resize(dx) => {
                // The handle is on the panel's outer edge.
                let dx = match self.state.position {
                    sidebar::Position::Left => dx,
                    sidebar::Position::Right => -dx,
                };
                list.resize(dx);
            }
            watchlist::Message::RemoveSection(index) => {
                list.remove_section(index);
            }
            watchlist::Message::Unstar(ticker) => {
                if self.tickers_table.favorited_tickers.contains(&ticker) {
                    return self.update(Message::TickersTable(
                        tickers_table::Message::FavoriteTicker(ticker),
                    ));
                }
            }
        }
        (Task::none(), None)
    }

    pub fn view(
        &self,
        audio_volume: Option<f32>,
        unread_alerts: usize,
        unread_reports: usize,
        accents: crate::theme::ThemeAccents,
    ) -> Element<'_, Message> {
        let state = &self.state;

        let tooltip_position = if state.position == sidebar::Position::Left {
            TooltipPosition::Right
        } else {
            TooltipPosition::Left
        };

        let is_table_open = self.tickers_table.is_shown;

        let nav_buttons = self.nav_buttons(
            is_table_open,
            audio_volume,
            unread_alerts,
            unread_reports,
            tooltip_position,
        );

        let tickers_table = if is_table_open {
            column![responsive(move |size| self
                .tickers_table
                .view(size)
                .map(Message::TickersTable))]
            .width(200)
        } else {
            column![]
        };

        let watchlist: Element<'_, Message> = if state.watchlist.open {
            let panel = watchlist::view(
                &state.watchlist,
                &self.tickers_table,
                &self.watchlist_view,
                watchlist::Host::Panel,
                accents,
            )
            .map(Message::Watchlist);
            let handle = crate::widget::resize_handle::resize_handle(|dx| {
                Message::Watchlist(watchlist::Message::Resize(dx))
            });
            // The handle sits on the edge away from the nav bar.
            match state.position {
                sidebar::Position::Left => row![panel, handle].spacing(2).into(),
                sidebar::Position::Right => row![handle, panel].spacing(2).into(),
            }
        } else {
            column![].into()
        };
        let any_open = is_table_open || state.watchlist.open;

        match state.position {
            sidebar::Position::Left => row![nav_buttons, tickers_table, watchlist],
            sidebar::Position::Right => row![watchlist, tickers_table, nav_buttons],
        }
        .spacing(if any_open { 8 } else { 4 })
        .into()
    }

    /// `watchlist_pane`: a watchlist pane is on screen, so prices refresh
    /// as often as with the panel open.
    pub fn subscription(&self, watchlist_pane: bool) -> Subscription<Message> {
        self.tickers_table
            .subscription(self.state.watchlist.open || watchlist_pane)
            .map(Message::TickersTable)
    }

    /// The one watchlist, for the watchlist panes to draw.
    pub fn watchlist(&self) -> &data::watchlist::Watchlist {
        &self.state.watchlist
    }

    /// Reports changed after this (ms since the Unix epoch) are unread.
    pub fn reports_seen_ms(&self) -> u64 {
        self.state.reports_seen_ms
    }

    /// Marks the reports changed up to `ms` as seen, here and in the file
    /// the panel tray icon reads.
    pub fn mark_reports_seen(&mut self, ms: u64) {
        if ms <= self.state.reports_seen_ms {
            return;
        }
        self.state.reports_seen_ms = ms;
        if let Err(error) = data::reports::mark_seen(ms) {
            log::warn!("could not save the seen reports: {error}");
        }
    }

    /// Takes the shared mark when the tray icon moved it, and shares this
    /// one when it is newer (also the first run after the move from the
    /// saved state).
    pub fn sync_reports_seen(&mut self) {
        let shared = data::reports::seen_ms();
        if shared > self.state.reports_seen_ms {
            self.state.reports_seen_ms = shared;
        } else if shared < self.state.reports_seen_ms
            && let Err(error) = data::reports::mark_seen(self.state.reports_seen_ms)
        {
            log::warn!("could not save the seen reports: {error}");
        }
    }

    fn nav_buttons(
        &self,
        is_table_open: bool,
        audio_volume: Option<f32>,
        unread_alerts: usize,
        unread_reports: usize,
        tooltip_position: TooltipPosition,
    ) -> iced::widget::Column<'_, Message> {
        let settings_modal_button = {
            let is_active = self.is_menu_active(sidebar::Menu::Settings)
                || self.is_menu_active(sidebar::Menu::ThemeEditor)
                || self.is_menu_active(sidebar::Menu::Network);

            button_with_tooltip(
                icon_text(Icon::Cog, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Settings)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let layout_modal_button = {
            let is_active = self.is_menu_active(sidebar::Menu::Layout);

            button_with_tooltip(
                icon_text(Icon::Layout, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Layout)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let ticker_search_button = {
            button_with_tooltip(
                icon_text(Icon::Search, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::TickersTable(self::tickers_table::Message::ToggleTable),
                None,
                tooltip_position,
                move |theme, status| {
                    crate::style::button::transparent(theme, status, is_table_open)
                },
            )
        };

        let audio_btn = {
            let is_active = self.is_menu_active(sidebar::Menu::Audio);

            let icon = match audio_volume.unwrap_or(0.0) {
                v if v >= 40.0 => Icon::SpeakerHigh,
                v if v > 0.0 => Icon::SpeakerLow,
                _ => Icon::SpeakerOff,
            };

            button_with_tooltip(
                icon_text(icon, 14).width(24).align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Audio)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let alerts_btn = {
            let is_active = self.is_menu_active(sidebar::Menu::Alerts);
            button_with_tooltip(
                crate::widget::bell::bell(unread_alerts),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Alerts)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let reports_btn = {
            let is_active = self.is_menu_active(sidebar::Menu::Reports);
            button_with_tooltip(
                crate::widget::paper::paper(unread_reports),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Reports)),
                Some("Daily reports"),
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let track_record_btn = {
            let is_active = self.is_menu_active(sidebar::Menu::TrackRecord);
            button_with_tooltip(
                icon_text(Icon::ChartOutline, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::TrackRecord)),
                Some("Track record"),
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let watchlist_button = {
            let is_open = self.state.watchlist.open;
            button_with_tooltip(
                icon_text(Icon::StarFilled, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleWatchlist,
                Some("Watchlist"),
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_open),
            )
        };

        column![
            ticker_search_button,
            watchlist_button,
            layout_modal_button,
            audio_btn,
            alerts_btn,
            reports_btn,
            track_record_btn,
            space::vertical(),
            settings_modal_button,
        ]
        .width(32)
        .spacing(8)
    }

    pub fn hide_tickers_table(&mut self) -> bool {
        let table = &mut self.tickers_table;

        if table.expand_ticker_card.is_some() {
            table.expand_ticker_card = None;
            return true;
        } else if table.is_shown {
            table.is_shown = false;
            return true;
        }

        false
    }

    pub fn is_menu_active(&self, menu: sidebar::Menu) -> bool {
        self.state.active_menu == Some(menu)
    }

    pub fn active_menu(&self) -> Option<sidebar::Menu> {
        self.state.active_menu
    }

    pub fn position(&self) -> sidebar::Position {
        self.state.position
    }

    pub fn set_menu(&mut self, menu: Option<sidebar::Menu>) {
        self.state.active_menu = menu;
    }

    pub fn sync_tickers_table_settings(&mut self) {
        let settings = &self.tickers_table.settings();
        self.state.tickers_table = Some(settings.clone());
    }

    pub fn tickers_info(&self) -> &FxHashMap<exchange::Ticker, Option<exchange::TickerInfo>> {
        self.tickers_table.metadata.tickers()
    }

    pub fn cache_enabled(&self) -> bool {
        self.tickers_table.metadata.cache_enabled()
    }

    pub fn set_cache_enabled(&mut self, enabled: bool) {
        self.tickers_table.metadata.set_cache_enabled(enabled);
    }

    pub fn force_refresh_metadata(&mut self) -> Option<Task<Message>> {
        self.tickers_table
            .force_refresh_metadata()
            .map(|task| task.map(Message::TickersTable))
    }

    /// Fetches these venues' metadata now, selected in the ticker list or not.
    pub fn retry_metadata_now(
        &mut self,
        venues: impl IntoIterator<Item = exchange::adapter::Venue>,
    ) -> Option<Task<Message>> {
        self.tickers_table
            .retry_metadata_now(venues)
            .map(|task| task.map(Message::TickersTable))
    }

    pub fn persist_metadata_cache(&self) {
        if self.tickers_table.metadata.cache_enabled() {
            self.tickers_table.metadata.save_to_file();
        }
    }

    pub fn last_metadata_update(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.tickers_table.last_metadata_update()
    }

    pub fn is_metadata_loading(&self) -> bool {
        self.tickers_table.is_metadata_loading()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::Ticker;
    use exchange::adapter::{AdapterHandles, Exchange};

    #[test]
    fn a_starred_ticker_the_exchange_dropped_can_be_removed() {
        let ticker = |symbol| Ticker::new(symbol, Exchange::OkexLinear);
        let (kept, dropped) = (ticker("BTC-USDT-SWAP"), ticker("PNUT-USDT-SWAP"));
        let saved = data::Sidebar {
            tickers_table: Some(data::tickers_table::Settings {
                favorited_tickers: vec![kept, dropped],
                ..Default::default()
            }),
            ..Default::default()
        };
        let handles = AdapterHandles::spawn_venues(&reqwest::Client::new(), [], None);
        // No market data arrives, so neither ticker has a row.
        let (mut sidebar, _) = Sidebar::new(&saved, false, handles);
        assert_eq!(sidebar.state.watchlist.len(), 2);

        let _ = sidebar.update(Message::PaneWatchlist(
            watchlist::Message::Unstar(dropped),
            None,
        ));
        assert_eq!(sidebar.state.watchlist.len(), 1);
        assert_eq!(sidebar.tickers_table.settings().favorited_tickers, [kept]);
    }
}
