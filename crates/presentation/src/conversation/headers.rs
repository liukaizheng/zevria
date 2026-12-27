//! Native request numbering, timing, and represented header indexes.

use chrono::{Local, NaiveTime, Timelike};

use super::{
    ConversationState, DisplayTurn, Duration, HeaderObservation, HeaderTiming, HistoryEntry,
    Instant, NativeHeader, PresentationRole,
};

/// Already in the local zone at the time of observation. Never reconvert on redraw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalMinute {
    hour: u8,
    minute: u8,
}

impl std::fmt::Display for LocalMinute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HeaderTime {
    pub start: Option<LocalMinute>,
    pub elapsed: Option<Duration>,
}

impl ConversationState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_header_time_for_test(&mut self, hour: u32, minute: u32, second: u32) {
        self.fixed_header_time = Some(NaiveTime::from_hms_opt(hour, minute, second).unwrap());
    }

    fn local_time(&self) -> NaiveTime {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(time) = self.fixed_header_time {
            return time;
        }
        Local::now().time()
    }

    fn local_minute(&self) -> LocalMinute {
        let time = self.local_time();
        LocalMinute {
            hour: time.hour() as u8,
            minute: time.minute() as u8,
        }
    }

    /// Replay rebuilds numbering only, without observing the current wall clock.
    pub fn allocate_turn(&mut self) -> DisplayTurn {
        self.allocate_prompt(None)
    }

    pub fn allocate_live_turn(&mut self) -> DisplayTurn {
        self.timing_revision += 1;
        self.allocate_prompt(Some(self.local_minute()))
    }

    fn allocate_prompt(&mut self, start: Option<LocalMinute>) -> DisplayTurn {
        let turn = DisplayTurn(self.prompt_count + 1);
        self.observe_header(NativeHeader::Prompt(turn), start);
        turn
    }

    pub fn allocate_call(&mut self, turn: DisplayTurn) -> NativeHeader {
        let call = self.call_counts.get(&turn).copied().unwrap_or_default() + 1;
        let header = NativeHeader::Assistant { turn, call };
        self.observe_header(header, None);
        header
    }

    fn observe_header(&mut self, header: NativeHeader, start: Option<LocalMinute>) {
        self.header_indices.insert(header, self.headers.len());
        match header {
            NativeHeader::Prompt(_) => self.prompt_count += 1,
            NativeHeader::Assistant { turn, .. } => *self.call_counts.entry(turn).or_default() += 1,
        }
        self.headers.push(HeaderObservation {
            history_index: self.history.len(),
            header,
            start,
            timing: None,
        });
    }

    pub fn start_header(&mut self, header: NativeHeader, now: Instant) {
        if matches!(header, NativeHeader::Assistant { .. })
            && let Some(&index) = self.header_indices.get(&header)
            && self.headers[index].timing.is_none()
        {
            // A duplicate observation must never reset a running or finished call.
            self.headers[index].start = Some(self.local_minute());
            self.headers[index].timing = Some(HeaderTiming::Running(now));
            self.running_headers.insert(header, now);
            self.timing_revision += 1;
        }
    }

    pub fn finish_header(&mut self, header: Option<NativeHeader>, now: Instant) {
        if let Some(header) = header
            && let Some(observation) = self
                .header_indices
                .get(&header)
                .and_then(|&index| self.headers.get_mut(index))
            && let Some(timing @ HeaderTiming::Running(_)) = &mut observation.timing
        {
            *timing = HeaderTiming::Finished(timing.elapsed(now));
            self.running_headers.remove(&header);
            self.timing_revision += 1;
        }
    }

    pub fn header_timing_revision(&self) -> u64 {
        self.timing_revision
    }

    pub fn running_header_seconds(
        &self,
        now: Instant,
    ) -> impl Iterator<Item = (NativeHeader, u64)> + '_ {
        self.running_headers.iter().map(move |(&header, &started)| {
            (header, now.saturating_duration_since(started).as_secs())
        })
    }

    /// Prompts have no duration; replayed headers have neither observation.
    pub fn header_timings(
        &self,
        now: Instant,
    ) -> impl Iterator<Item = (NativeHeader, HeaderTime)> + '_ {
        self.headers.iter().filter_map(move |observation| {
            let start = observation.start;
            let elapsed = observation
                .timing
                .as_ref()
                .map(|timing| timing.elapsed(now));
            (start.is_some() || elapsed.is_some())
                .then_some((observation.header, HeaderTime { start, elapsed }))
        })
    }

    pub fn represented_header_indices(&self, header: NativeHeader) -> &[usize] {
        self.represented_headers
            .get(&header)
            .map_or(&[], Vec::as_slice)
    }

    pub fn represented_header_index(&self, header: NativeHeader) -> Option<usize> {
        self.represented_header_indices(header).last().copied()
    }

    pub fn represents_header(&self, header: NativeHeader) -> bool {
        self.represented_header_indices(header).iter().rev().any(|&index| {
            matches!(&self.history[index], HistoryEntry::Conversation(entry)
                if entry.blocks.iter().any(|block| block.role == Some(PresentationRole::Assistant) && block.visible(false)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_live_starts_capture_local_minutes_without_rounding_or_resetting() {
        let mut state = ConversationState::default();
        let now = Instant::now();
        let restored = state.allocate_turn();
        state.allocate_call(restored);
        assert_eq!(state.header_timings(now).count(), 0);
        assert_eq!(state.header_timing_revision(), 0);

        state.set_header_time_for_test(0, 0, 59);
        let turn = state.allocate_live_turn();
        assert_eq!(state.header_timing_revision(), 1);
        for (hour, minute) in [(9, 5), (13, 7), (23, 59)] {
            state.set_header_time_for_test(hour, minute, 59);
            let call = state.allocate_call(turn);
            state.start_header(call, now);
            state.set_header_time_for_test(0, 1, 0);
            state.start_header(call, now + Duration::from_secs(1));
            state.finish_header(Some(call), now + Duration::from_secs(2));
            state.start_header(call, now + Duration::from_secs(3));
        }
        let times = state
            .header_timings(now + Duration::from_secs(60))
            .map(|(_, time)| (time.start.unwrap().to_string(), time.elapsed))
            .collect::<Vec<_>>();
        let elapsed = Some(Duration::from_secs(2));
        assert_eq!(
            times,
            [
                ("00:00".into(), None),
                ("09:05".into(), elapsed),
                ("13:07".into(), elapsed),
                ("23:59".into(), elapsed),
            ]
        );
        assert_eq!(state.header_timing_revision(), 7);
    }
}
