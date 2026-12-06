use super::*;
use time::{format_description::well_known::Rfc3339, Date, Month, OffsetDateTime};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ClipFilter {
    #[default]
    Week,
    Month,
    All,
    Featured,
    Period(ClipPeriod),
}

impl ClipFilter {
    fn days(self) -> Option<i64> {
        match self {
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::All | Self::Featured | Self::Period(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClipDates {
    pub from: Date,
    pub through: Date,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ClipPeriod {
    start: OffsetDateTime,
    end: OffsetDateTime,
}

impl ClipPeriod {
    pub fn new(from: Date, through: Date) -> Result<Self> {
        Self::from_days(from, through, local_day_start)
    }

    fn from_days(
        from: Date,
        through: Date,
        day_start: impl Fn(Date) -> Result<OffsetDateTime>,
    ) -> Result<Self> {
        anyhow::ensure!(
            from <= through,
            "{}",
            crate::i18n::text("Дата начала должна быть раньше окончания или совпадать с ним")
        );
        let next = through
            .next_day()
            .context(crate::i18n::text("Недопустимая дата окончания"))?;
        let start = day_start(from)?;
        let end = day_start(next)?;
        Ok(Self { start, end })
    }

    fn contains(self, clip: &Clip) -> bool {
        OffsetDateTime::parse(&clip.created_at, &Rfc3339)
            .is_ok_and(|at| (self.start..self.end).contains(&at))
    }
}

fn local_day_start(date: Date) -> Result<OffsetDateTime> {
    use windows_sys::Win32::{
        Foundation::SYSTEMTIME, System::Time::TzSpecificLocalTimeToSystemTimeEx,
    };
    let local = SYSTEMTIME {
        wYear: date.year().try_into()?,
        wMonth: u16::from(u8::from(date.month())),
        wDay: u16::from(date.day()),
        ..unsafe { std::mem::zeroed() }
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    anyhow::ensure!(
        unsafe { TzSpecificLocalTimeToSystemTimeEx(std::ptr::null(), &local, &mut utc) } != 0,
        "{}",
        crate::i18n::text("Не удалось определить местное время для выбранной даты")
    );
    let date = Date::from_calendar_date(
        i32::from(utc.wYear),
        Month::try_from(utc.wMonth as u8)?,
        utc.wDay as u8,
    )?;
    Ok(date
        .with_hms(utc.wHour as u8, utc.wMinute as u8, utc.wSecond as u8)?
        .assume_utc())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ClipSort {
    #[default]
    Views,
    Newest,
    Oldest,
}

impl ClipSort {
    pub const OPTIONS: [(Self, &'static str); 3] = [
        (Self::Views, "По просмотрам"),
        (Self::Newest, "Сначала новые"),
        (Self::Oldest, "Сначала старые"),
    ];

    pub fn label(self) -> &'static str {
        Self::OPTIONS
            .iter()
            .find_map(|&(sort, label)| (sort == self).then(|| crate::i18n::text(label)))
            .unwrap_or(crate::i18n::text("По просмотрам"))
    }

    pub fn apply(self, clips: &mut [&Clip]) {
        use std::cmp::Reverse;
        use time::{format_description::well_known::Rfc3339, OffsetDateTime};
        let date = |clip: &Clip| OffsetDateTime::parse(&clip.created_at, &Rfc3339).ok();
        match self {
            Self::Views => clips.sort_by_key(|clip| Reverse(clip.view_count)),
            Self::Newest => clips.sort_by_cached_key(|clip| {
                let at = date(clip);
                (at.is_none(), Reverse(at))
            }),
            Self::Oldest => clips.sort_by_cached_key(|clip| {
                let at = date(clip);
                (at.is_none(), at)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_period_includes_the_entire_last_local_day() {
        let day = Date::from_calendar_date(2026, Month::March, 29).unwrap();
        let next = day.next_day().unwrap();
        let start_of_day = |date: Date| {
            let hours = if date == day { 1 } else { 2 };
            Ok(date
                .midnight()
                .assume_offset(time::UtcOffset::from_hms(hours, 0, 0)?))
        };
        let period = ClipPeriod::from_days(day, day, start_of_day).unwrap();
        assert_eq!(period.end - period.start, time::Duration::hours(23));
        let clip_at = |at: OffsetDateTime| Clip {
            id: "clip".into(),
            game_id: String::new(),
            title: String::new(),
            creator_name: String::new(),
            thumbnail_url: String::new(),
            view_count: 0,
            duration: 10.,
            created_at: at.format(&Rfc3339).unwrap(),
        };
        assert!(period.contains(&clip_at(period.start)));
        assert!(period.contains(&clip_at(period.end - time::Duration::seconds(1))));
        assert!(!period.contains(&clip_at(period.end)));
        assert!(!period.contains(&clip_at(period.start - time::Duration::seconds(1))));
        assert!(ClipPeriod::from_days(next, day, start_of_day).is_err());
    }

    #[test]
    fn matching_and_date_sorting_use_title_creator_and_actual_timestamp() {
        let clip = |id: &str, title: &str, author: &str, date: &str| Clip {
            id: id.into(),
            game_id: id.into(),
            title: title.into(),
            creator_name: author.into(),
            thumbnail_url: String::new(),
            duration: 10.,
            view_count: 1,
            created_at: date.into(),
        };
        let a = clip("a", "Лучший матч", "Зритель", "2026-12-03T00:30:00+03:00");
        let b = clip("b", "Финал", "Автор Матча", "2026-12-02T22:00:00Z");
        let c = clip("c", "Комментатор", "Архив", "unknown");
        assert!(clip_matches(&a, "матч", None));
        assert!(clip_matches(&b, "матч", Some("b")));
        assert!(!clip_matches(&a, "матч", Some("b")));
        assert!(!clip_matches(&c, "матч", Some("c")));
        assert!(clip_matches(&c, "", Some("c")));
        let mut clips = [&a, &c, &b];
        ClipSort::Newest.apply(&mut clips);
        assert_eq!(clips.map(|c| c.id.as_str()), ["b", "a", "c"]);
        ClipSort::Oldest.apply(&mut clips);
        assert_eq!(clips.map(|c| c.id.as_str()), ["a", "b", "c"]);
    }
    #[test]
    fn category_filter_includes_later_pages_and_clears_without_losing_clips() {
        let mut feed = ClipFeed::default();
        let page = |id: &str, game_id: &str, cursor: Option<&str>| ClipPage {
            clips: vec![serde_json::from_value(serde_json::json!({
                "id": id, "game_id": game_id, "title": "Финал", "creator_name": "Автор",
                "created_at": "2026-12-03T00:00:00Z", "duration": 10.0,
                "view_count": 1, "thumbnail_url": ""
            }))
            .unwrap()],
            cursor: cursor.map(str::to_owned),
        };
        let count = |feed: &ClipFeed, category| {
            feed.items
                .iter()
                .filter(|clip| clip_matches(clip, "финал", category))
                .count()
        };
        feed.finish(Ok(page("first", "", Some("next"))));
        assert_eq!(count(&feed, Some("509658")), 0);
        assert_eq!(feed.cursor.as_deref(), Some("next"));
        feed.finish(Ok(page("second", "509658", None)));
        assert_eq!(count(&feed, Some("509658")), 1);
        assert_eq!(count(&feed, None), 2);
        assert!(feed.cursor.is_none());
    }

    #[test]
    fn oldest_history_retries_the_same_range_and_ignores_overlapping_clips() {
        let date = |text| OffsetDateTime::parse(text, &Rfc3339).unwrap();
        let created = date("2018-02-03T12:34:56Z");
        let now = date("2026-12-04T09:50:15Z");
        let mut archive = OldestClips::default();
        let first = archive.begin(Some(created), now).unwrap();
        assert_eq!(first.start, date("2018-02-03T12:34:00Z"));
        assert_eq!(first.end, first.start + time::Duration::days(14));
        assert_eq!(archive.checking.as_ref(), Some(&first));
        assert!(archive.begin(Some(created), now).is_none());

        archive.finish(Err("Network unavailable".into()));
        assert_eq!(archive.begin(Some(created), now), Some(first.clone()));
        let clip = |id: &str, timestamp: OffsetDateTime| Clip {
            id: id.into(),
            game_id: String::new(),
            title: id.into(),
            creator_name: String::new(),
            thumbnail_url: String::new(),
            view_count: 0,
            duration: 8.,
            created_at: timestamp.format(&Rfc3339).unwrap(),
        };
        archive.finish(Ok(vec![
            clip("next", first.end),
            clip("earliest", created),
            clip("duplicate", first.start - time::Duration::minutes(1)),
            clip("earliest", created),
        ]));
        assert_eq!(archive.feed.items.len(), 1);
        assert_eq!(archive.feed.items[0].id, "earliest");
        assert!(archive.checking.is_none());

        let second = archive.begin(Some(created), now).unwrap();
        assert_eq!(second.start, first.end);
        assert_eq!(second.end, second.start + time::Duration::days(14));
    }

    #[test]
    fn oldest_history_grows_empty_windows_and_stops_at_the_original_cutoff() {
        let now = OffsetDateTime::parse("2026-12-04T12:00:18Z", &Rfc3339).unwrap();
        let account = now - time::Duration::days(35);
        let mut archive = OldestClips::default();
        let first = archive.begin(Some(account), now).unwrap();
        archive.finish(Ok(vec![]));
        let second = archive
            .begin(Some(account), now + time::Duration::days(2))
            .unwrap();
        assert_eq!(second.start, first.end);
        assert_eq!(second.end, minute_boundary(now, 1));
        assert!(second.end - second.start > time::Duration::days(14));
        archive.finish(Ok(vec![]));
        assert!(!archive.has_more());
        assert!(archive.begin(Some(account), now).is_none());

        let mut legacy = OldestClips::default();
        assert_eq!(legacy.begin(None, now).unwrap().start, HISTORY_START);
    }
}

pub(super) fn clip_matches(clip: &Clip, query: &str, game_id: Option<&str>) -> bool {
    game_id.is_none_or(|id| clip.game_id == id)
        && (query.is_empty()
            || clip.title.to_lowercase().contains(query)
            || clip.creator_name.to_lowercase().contains(query))
}

#[derive(Default)]
pub(super) struct ClipFeed {
    pub items: Vec<Clip>,
    pub cursor: Option<String>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    until: Option<time::OffsetDateTime>,
    history_until: Option<time::OffsetDateTime>,
}

impl ClipFeed {
    pub fn has_more_history(&self) -> bool {
        self.history_until.is_none_or(|until| until > HISTORY_START)
    }

    fn merge(&mut self, clips: Vec<Clip>) {
        let mut known: std::collections::HashSet<_> =
            self.items.iter().map(|c| c.id.clone()).collect();
        self.items
            .extend(clips.into_iter().filter(|c| known.insert(c.id.clone())));
    }

    pub fn finish_history(&mut self, result: Reply<(time::OffsetDateTime, Vec<Clip>)>) {
        self.loading = false;
        match result {
            Ok((start, clips)) => {
                self.history_until = Some(start);
                self.merge(clips);
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn finish(&mut self, result: Reply<ClipPage>) {
        self.loading = false;
        match result {
            Ok(page) => {
                self.loaded = true;
                self.merge(page.clips);
                self.cursor = page
                    .cursor
                    .filter(|next| Some(next) != self.cursor.as_ref());
            }
            Err(error) => self.error = Some(error),
        }
    }
}

#[derive(Default)]
pub(super) struct OldestClips {
    pub feed: ClipFeed,
    pub checking: Option<std::ops::Range<OffsetDateTime>>,
    checked_until: Option<OffsetDateTime>,
    window_days: i64,
}

impl OldestClips {
    pub fn has_more(&self) -> bool {
        self.checked_until
            .zip(self.feed.until)
            .is_none_or(|(checked, end)| checked < end)
    }

    fn begin(
        &mut self,
        created_at: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Option<std::ops::Range<OffsetDateTime>> {
        if self.feed.loading || !self.has_more() {
            return None;
        }
        let end = *self
            .feed
            .until
            .get_or_insert_with(|| clip_snapshot_end(now));
        let origin = minute_boundary(
            created_at
                .unwrap_or(HISTORY_START)
                .clamp(HISTORY_START, end),
            0,
        );
        let start = self.checked_until.unwrap_or(origin);
        if start >= end {
            self.checked_until = Some(end);
            return None;
        }
        let range = start..(start + time::Duration::days(self.window_days.max(14))).min(end);
        self.checking = Some(range.clone());
        self.feed.loading = true;
        self.feed.error = None;
        Some(range)
    }

    pub fn finish(&mut self, result: Reply<Vec<Clip>>) {
        let Some(range) = self.checking.take() else {
            return;
        };
        let result = result.map(|mut clips| {
            clips.retain(|clip| {
                OffsetDateTime::parse(&clip.created_at, &Rfc3339)
                    .is_ok_and(|date| range.contains(&date))
            });
            self.checked_until = Some(range.end);
            self.window_days = if clips.is_empty() {
                (self.window_days.max(14) * 3).min(365)
            } else {
                14
            };
            ClipPage {
                clips,
                cursor: None,
            }
        });
        self.feed.finish(result);
    }
}

fn minute_boundary(date: OffsetDateTime, advance: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp((date.unix_timestamp().div_euclid(60) + advance) * 60)
        .expect("Twitch timestamp within minute bounds")
}

fn clip_snapshot_end(now: OffsetDateTime) -> OffsetDateTime {
    minute_boundary(now, 1)
}

#[derive(Default)]
pub(super) struct ClipCategoryPicker {
    pub open: bool,
    pub selected: Option<crate::services::discovery::CategoryCard>,
    pub query: String,
    pub options: browse::Cards<crate::services::discovery::CategoryCard>,
    pub request: u64,
    pub search_after: Option<Instant>,
}

pub(super) struct ChannelMedia {
    pub telegram: super::telegram::TelegramHistory,
    pub social_links: Vec<ProfileLink>,
    pub panels: Option<Reply<ChannelPanels>>,
    pub panels_loading: bool,
    pub followers: Option<u64>,
    pub followers_requested: bool,
    pub following: Option<bool>,
    pub next_follow_check: Option<Instant>,
    pub clip_filter: ClipFilter,
    pub clip_sort: ClipSort,
    pub clip_query: String,
    pub clip_category: ClipCategoryPicker,
    pub clip_visible: usize,
    pub clip_dates: Option<ClipDates>,
    pub clip_dialog_rect: Option<egui::Rect>,
    pub clips: BTreeMap<ClipFilter, ClipFeed>,
    pub oldest_clips: OldestClips,
    pub week: Option<time::Date>,
    pub schedule: Option<Reply<ChannelWeek>>,
    pub schedule_loading: bool,
}

impl Default for ChannelMedia {
    fn default() -> Self {
        Self {
            telegram: Default::default(),
            social_links: Vec::new(),
            panels: None,
            panels_loading: false,
            followers: None,
            followers_requested: false,
            following: None,
            next_follow_check: None,
            clip_filter: ClipFilter::default(),
            clip_sort: ClipSort::default(),
            clip_query: String::new(),
            clip_category: Default::default(),
            clip_visible: 24,
            clip_dates: None,
            clip_dialog_rect: None,
            clips: BTreeMap::new(),
            oldest_clips: OldestClips::default(),
            week: None,
            schedule: None,
            schedule_loading: false,
        }
    }
}

const HISTORY_START: time::OffsetDateTime =
    match time::OffsetDateTime::from_unix_timestamp(1_451_606_400) {
        Ok(date) => date,
        Err(_) => panic!("invalid history start"),
    };

impl Desk {
    pub(super) fn load_channel_panels(&mut self) {
        if self.channel_media.panels_loading || self.channel_login.is_empty() {
            return;
        }
        self.channel_media.panels = None;
        self.channel_media.panels_loading = true;
        let id = self.state.channel_epoch;
        let login = self.channel_login.clone();
        self.job(move |s| Event::ChannelPanels(id, reply(s.channel_panels(&login))));
    }

    pub(super) fn load_channel_followers(&mut self, channel: &str) {
        if self.channel_media.followers_requested {
            return;
        }
        self.channel_media.followers_requested = true;
        let channel = channel.to_owned();
        let login = self.channel_login.clone();
        let id = self.state.channel_epoch;
        self.job(move |s| {
            Event::Followers(id, s.channel_followers(&channel, &login).ok().flatten())
        });
    }

    pub(super) fn check_channel_follow(&mut self, channel: &Channel) {
        let now = Instant::now();
        if !self.services.can_read_follows()
            || self
                .channel_media
                .next_follow_check
                .is_some_and(|next| next > now)
        {
            return;
        }
        self.channel_media.next_follow_check = Some(now + Duration::from_secs(25));
        let broadcaster = channel.id.clone();
        let epoch = self.state.channel_epoch;
        self.job(move |s| Event::ChannelFollow(epoch, s.follows_channel(&broadcaster).ok()));
    }

    pub(super) fn load_oldest_clips(&mut self, channel: &Channel) {
        if self.state.login.is_none() {
            return;
        }
        let Some(range) = self
            .channel_media
            .oldest_clips
            .begin(channel.created_at, OffsetDateTime::now_utc())
        else {
            return;
        };
        let id = self.state.channel_epoch;
        let broadcaster = channel.id.clone();
        self.job(move |services| {
            Event::OldestClips(id, reply(services.clips_in_period(&broadcaster, range)))
        });
    }

    pub(super) fn load_clips(
        &mut self,
        channel: &str,
        filter: ClipFilter,
        more: bool,
        complete: bool,
    ) {
        let feed = self.channel_media.clips.entry(filter).or_default();
        let history = filter == ClipFilter::All && complete;
        if self.state.login.is_none()
            || feed.loading
            || history && !feed.has_more_history()
            || !history && more && feed.cursor.is_none()
        {
            return;
        }
        feed.loading = true;
        feed.error = None;
        let until = *feed
            .until
            .get_or_insert_with(|| clip_snapshot_end(OffsetDateTime::now_utc()));
        let channel = channel.to_owned();
        let id = self.state.channel_epoch;
        if let ClipFilter::Period(period) = filter {
            self.job(move |s| {
                let result =
                    s.clips_in_period(&channel, period.start..period.end)
                        .map(|mut clips| {
                            clips.retain(|clip| period.contains(clip));
                            ClipPage {
                                clips,
                                cursor: None,
                            }
                        });
                Event::Clips(id, filter, reply(result))
            });
        } else if history {
            let end = feed.history_until.unwrap_or(until);
            let days = if feed.history_until.is_none() {
                30
            } else {
                365
            };
            let start = (end - time::Duration::days(days)).max(HISTORY_START);
            self.job(move |s| {
                Event::ClipHistory(
                    id,
                    reply(
                        s.clips_in_period(&channel, start..end)
                            .map(|clips| (start, clips)),
                    ),
                )
            });
        } else {
            let range = filter
                .days()
                .map(|days| (until - time::Duration::days(days))..until);
            let after = more.then(|| feed.cursor.clone()).flatten();
            self.job(move |s| {
                Event::Clips(
                    id,
                    filter,
                    reply(s.channel_clips(
                        &channel,
                        range,
                        filter == ClipFilter::Featured,
                        after.as_deref(),
                        complete,
                    )),
                )
            });
        }
    }

    pub(super) fn load_channel_week(
        &mut self,
        channel: &str,
        week: time::Date,
        offset: time::UtcOffset,
    ) {
        self.channel_media.week = Some(week);
        self.channel_media.schedule = None;
        self.channel_media.schedule_loading = true;
        let id = self.state.channel_epoch;
        let channel = channel.to_owned();
        self.job(move |s| {
            Event::Schedule(
                id,
                week,
                reply(s.channel_week(&channel, week.midnight().assume_offset(offset))),
            )
        });
    }

    pub(super) fn play_clip(&mut self, clip: Clip) -> Result<()> {
        let player = WebPlayer::new(
            self.auth_window.handle(),
            self.ctx.clone(),
            self.web_profile,
        )?;
        player.open_clip(&clip.id)?;
        self.stop_media();
        self.status.clear();
        self.clip_view = Some((clip, Rc::new(player)));
        self.page = Page::Clip;
        Ok(())
    }
}
