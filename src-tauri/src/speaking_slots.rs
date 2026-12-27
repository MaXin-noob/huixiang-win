//! 说话浮窗槽位状态机：0.5s 残留、首次出现顺序、每人固定槽位、满员策略。
//!
//! 设计：
//! - `roster` 的**下标就是槽位号**，身份（昵称 + 头像）一旦拿到槽位就固定；
//!   新发言人追加到 `roster` 末尾（从上往下排列）。
//! - 人停止说话后 `silent_since` 记下「观察到停止」的时刻，在 `LINGER`（500ms）内仍算可见；
//!   期间又说话则清除 `silent_since`（续上）。
//! - 槽位满员时：只复用「当前不在说话的人」中最久未发言（`silent_since` 最早）的槽位；
//!   如果所有人都在说话，则忽略新发言人——绝不重排或挤掉正在说话的人。
//! - `roster` 最多 `capacity`（= 设置里的 `overlay.maxUsers`，1–10）人，空闲过的人仍保留
//!   槽位记忆，再次说话时回到原位置；只有被满员策略复用或缩容时才会失去槽位。
//!
//! 这是一个纯状态机（时间由调用方传入 `Instant`），方便单元测试；Rust 侧
//! `speaking_overlay` 负责把 `visible()` 结果下发到浮窗页面，并用后台计时器在残留
//! 到期时重新计算。

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::settings::{MAX_OVERLAY_USERS, MIN_OVERLAY_USERS};
use crate::speaking_overlay::SpeakingUser;

/// 停止说话后的残留时长。
pub(crate) const LINGER: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    user: SpeakingUser,
    /// 本次上报中是否正在说话。
    talking: bool,
    /// 最近一次观察到「停止说话」的时刻（`talking` 为 false 时有效）。
    silent_since: Option<Instant>,
}

/// 要显示在浮窗上的一个头像及其固定槽位（0 起始）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct OverlaySlot {
    pub slot: usize,
    pub name: String,
    pub avatar: String,
}

/// 说话浮窗槽位状态机。
#[derive(Debug, Clone)]
pub(crate) struct SpeakingSlots {
    roster: Vec<Entry>,
    capacity: usize,
    linger: Duration,
}

impl Default for SpeakingSlots {
    fn default() -> Self {
        Self::new(5)
    }
}

impl SpeakingSlots {
    pub(crate) fn new(capacity: usize) -> Self {
        let capacity = capacity.clamp(MIN_OVERLAY_USERS as usize, MAX_OVERLAY_USERS as usize);
        Self {
            roster: Vec::new(),
            capacity,
            linger: LINGER,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.roster.len()
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// 调整槽位容量（对应设置里的 `overlay.maxUsers`）。
    /// 缩容时优先保留正在说话的人，其次按原顺序补足非说话者；保留下来的相对顺序不变。
    pub(crate) fn set_capacity(&mut self, capacity: usize) {
        let capacity = capacity.clamp(MIN_OVERLAY_USERS as usize, MAX_OVERLAY_USERS as usize);
        if capacity == self.capacity {
            return;
        }
        self.capacity = capacity;
        if self.roster.len() <= capacity {
            return;
        }
        let talking_count = self.roster.iter().filter(|e| e.talking).count();
        let mut keep = vec![false; self.roster.len()];
        let mut kept = 0usize;
        if talking_count >= capacity {
            for (i, entry) in self.roster.iter().enumerate() {
                if entry.talking && kept < capacity {
                    keep[i] = true;
                    kept += 1;
                }
            }
        } else {
            for (i, entry) in self.roster.iter().enumerate() {
                if entry.talking {
                    keep[i] = true;
                    kept += 1;
                }
            }
            for (i, entry) in self.roster.iter().enumerate() {
                if !entry.talking && kept < capacity {
                    keep[i] = true;
                    kept += 1;
                }
            }
        }
        let old = std::mem::take(&mut self.roster);
        self.roster = old
            .into_iter()
            .enumerate()
            .filter_map(|(i, entry)| if keep[i] { Some(entry) } else { None })
            .collect();
    }

    fn same_identity(a: &SpeakingUser, b: &SpeakingUser) -> bool {
        a.name == b.name && a.avatar == b.avatar
    }

    /// 用一次上报（当前正在说话的成员；数组顺序只影响同一批新发言人的先后）推进状态机。
    pub(crate) fn update(&mut self, active: &[SpeakingUser], now: Instant) {
        // 1. 之前正在说话、这次不再出现的人：从此刻开始计算 500ms 残留。
        for entry in &mut self.roster {
            if entry.talking {
                entry.talking = false;
                entry.silent_since = Some(now);
            }
        }

        // 2. 已记录身份的人：恢复说话（续上），不改槽位。
        let mut new_users: Vec<&SpeakingUser> = Vec::new();
        for user in active {
            if let Some(pos) = self
                .roster
                .iter()
                .position(|entry| Self::same_identity(&entry.user, user))
            {
                let entry = &mut self.roster[pos];
                entry.talking = true;
                entry.silent_since = None;
            } else if !new_users
                .iter()
                .any(|existing| Self::same_identity(existing, user))
            {
                new_users.push(user);
            }
        }

        // 3. 新发言人：追加到末尾；满员时复用最久未发言的非说话槽位，全在说话则忽略。
        for user in new_users {
            if self.roster.len() < self.capacity {
                self.roster.push(Entry {
                    user: user.clone(),
                    talking: true,
                    silent_since: None,
                });
                continue;
            }
            let Some(index) = self.eviction_candidate() else {
                // 所有槽位都在说话：不挤掉任何正在说话的人，新发言人等下次机会。
                break;
            };
            self.roster[index] = Entry {
                user: user.clone(),
                talking: true,
                silent_since: None,
            };
        }
    }

    /// 满员时被复用的槽位：非说话者中 `silent_since` 最早（最久未发言）的那个。
    fn eviction_candidate(&self) -> Option<usize> {
        self.roster
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.talking)
            .min_by_key(|(_, entry)| entry.silent_since)
            .map(|(index, _)| index)
    }

    fn is_visible(&self, entry: &Entry, now: Instant) -> bool {
        if entry.talking {
            return true;
        }
        matches!(entry.silent_since, Some(since) if now < since + self.linger)
    }

    /// 当前应显示在浮窗上的头像（按槽位号升序）；残留到期的人不包含在内。
    pub(crate) fn visible(&self, now: Instant) -> Vec<OverlaySlot> {
        self.roster
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.is_visible(entry, now))
            .map(|(slot, entry)| OverlaySlot {
                slot,
                name: entry.user.name.clone(),
                avatar: entry.user.avatar.clone(),
            })
            .collect()
    }

    /// 下一个残留到期时刻（严格晚于 `now`），用于调度后台计时器。
    pub(crate) fn next_expiry(&self, now: Instant) -> Option<Instant> {
        self.roster
            .iter()
            .filter(|entry| !entry.talking)
            .filter_map(|entry| entry.silent_since.map(|since| since + self.linger))
            .filter(|deadline| *deadline > now)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(name: &str) -> SpeakingUser {
        SpeakingUser {
            name: name.to_string(),
            avatar: String::new(),
        }
    }

    fn names(list: &[OverlaySlot]) -> Vec<(usize, &str)> {
        list.iter()
            .map(|item| (item.slot, item.name.as_str()))
            .collect()
    }

    #[test]
    fn linger_keeps_stopped_user_for_500ms_then_removes() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(5);
        slots.update(&[u("A")], t0);
        assert_eq!(names(&slots.visible(t0)), vec![(0, "A")]);

        // 从观察到停止（t0+100ms）起保留 500ms。
        slots.update(&[], t0 + Duration::from_millis(100));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(599))),
            vec![(0, "A")]
        );
        assert!(slots.visible(t0 + Duration::from_millis(600)).is_empty());
        assert_eq!(
            slots.next_expiry(t0 + Duration::from_millis(100)),
            Some(t0 + Duration::from_millis(600))
        );
        assert_eq!(slots.next_expiry(t0 + Duration::from_millis(600)), None);
    }

    #[test]
    fn speaking_again_within_linger_extends_and_keeps_slot() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(5);
        slots.update(&[u("A"), u("B")], t0);
        slots.update(&[u("A")], t0 + Duration::from_millis(100)); // B 停止
        slots.update(&[u("A"), u("B")], t0 + Duration::from_millis(400)); // B 在残留期内又说话
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(900))),
            vec![(0, "A"), (1, "B")]
        );
        slots.update(&[u("A")], t0 + Duration::from_millis(450)); // B 再次停止
        // 续期后从 t0+450 起再保留 500ms。
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(949))),
            vec![(0, "A"), (1, "B")]
        );
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(950))),
            vec![(0, "A")]
        );
    }

    #[test]
    fn new_speakers_append_below_existing_not_dom_order() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(5);
        slots.update(&[u("B")], t0);
        // 第二次上报 DOM 顺序把新来的 A 放在 B 前面，A 仍应追加到 B 下面。
        slots.update(&[u("A"), u("B")], t0 + Duration::from_millis(10));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(10))),
            vec![(0, "B"), (1, "A")]
        );
        // DOM 顺序反复变化也不重排。
        slots.update(&[u("B"), u("A")], t0 + Duration::from_millis(20));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(20))),
            vec![(0, "B"), (1, "A")]
        );
        slots.update(&[u("A"), u("B")], t0 + Duration::from_millis(30));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(30))),
            vec![(0, "B"), (1, "A")]
        );
    }

    #[test]
    fn fixed_slot_survives_silence_and_return() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(5);
        slots.update(&[u("A"), u("B")], t0);
        let t1 = t0 + Duration::from_millis(100);
        slots.update(&[u("A")], t1); // B 停止
        // 残留期内 B 仍在原槽位 1，A 仍在 0。
        assert_eq!(
            names(&slots.visible(t1 + Duration::from_millis(100))),
            vec![(0, "A"), (1, "B")]
        );
        // 残留结束 B 消失，A 不移动。
        assert_eq!(
            names(&slots.visible(t1 + Duration::from_millis(500))),
            vec![(0, "A")]
        );
        // B 稍后再次说话：仍回到槽位 1，而不是新位置；A 仍在 0。
        slots.update(&[u("B")], t1 + Duration::from_millis(1000));
        assert_eq!(
            names(&slots.visible(t1 + Duration::from_millis(1000))),
            vec![(0, "A"), (1, "B")]
        );
        // A 的残留结束后，B 仍固定槽位 1。
        assert_eq!(
            names(&slots.visible(t1 + Duration::from_millis(1600))),
            vec![(1, "B")]
        );
    }

    #[test]
    fn idle_visible_users_do_not_jump_when_others_speak_or_stop() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(5);
        slots.update(&[u("A"), u("B"), u("C")], t0);
        slots.update(&[u("A"), u("B")], t0 + Duration::from_millis(100)); // C 停
        slots.update(&[u("A")], t0 + Duration::from_millis(120)); // B 停
        // 三人都还在残留期（C 到 600ms、B 到 620ms），槽位不变。
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(200))),
            vec![(0, "A"), (1, "B"), (2, "C")]
        );
        // B、C 消失后 A 仍固定在槽位 0。
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(700))),
            vec![(0, "A")]
        );
    }

    #[test]
    fn full_roster_ignores_new_speaker_while_all_talking() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(3);
        slots.update(&[u("A"), u("B"), u("C")], t0);
        slots.update(
            &[u("A"), u("B"), u("C"), u("D")],
            t0 + Duration::from_millis(10),
        );
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(10))),
            vec![(0, "A"), (1, "B"), (2, "C")]
        );
        // D 没有被记录进名单。
        assert_eq!(slots.len(), 3);
    }

    #[test]
    fn full_roster_reuses_longest_idle_slot_without_moving_talking() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(3);
        slots.update(&[u("A"), u("B"), u("C")], t0);
        slots.update(&[u("A"), u("C")], t0 + Duration::from_millis(100)); // B 停
        slots.update(&[u("C")], t0 + Duration::from_millis(200)); // A 停
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(200))),
            vec![(0, "A"), (1, "B"), (2, "C")]
        );
        // 新发言人 E：复用最久未发言的 B（槽位 1）；A 仍在 0、C 仍在 2。
        slots.update(&[u("C"), u("E")], t0 + Duration::from_millis(210));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(210))),
            vec![(0, "A"), (1, "E"), (2, "C")]
        );
    }

    #[test]
    fn capacity_shrink_prefers_talking_and_preserves_order() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(4);
        slots.update(&[u("A"), u("B"), u("C"), u("D")], t0);
        // 只有 B 在说话；缩到 2：先保留 B（说话中），再按原顺序补 A。
        slots.update(&[u("B")], t0 + Duration::from_millis(10));
        slots.set_capacity(2);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots.capacity(), 2);
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(20))),
            vec![(0, "A"), (1, "B")]
        );
        // 满员后新发言人 E 不会挤掉正在说话的 B。
        slots.update(&[u("B"), u("E")], t0 + Duration::from_millis(30));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(30))),
            vec![(0, "E"), (1, "B")]
        );
        // 容量复位/扩大后仍可追加。
        slots.set_capacity(4);
        slots.update(&[u("B"), u("E"), u("F")], t0 + Duration::from_millis(40));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(40))),
            vec![(0, "E"), (1, "B"), (2, "F")]
        );
    }

    #[test]
    fn roster_remembers_idle_users_until_evicted() {
        let t0 = Instant::now();
        let mut slots = SpeakingSlots::new(2);
        slots.update(&[u("A")], t0);
        // 600ms 时才观察到 A 停止：残留期从此刻起算 500ms。
        slots.update(&[], t0 + Duration::from_millis(600));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(600))),
            vec![(0, "A")]
        );
        assert!(slots.visible(t0 + Duration::from_millis(1100)).is_empty());
        // A 仍在名单里（槽位 0）：再次说话回到原位。
        slots.update(&[u("A")], t0 + Duration::from_millis(700));
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(700))),
            vec![(0, "A")]
        );
        // 之后 B、C 依次说话填满并复用槽位。
        slots.update(&[u("A"), u("B")], t0 + Duration::from_millis(800));
        slots.update(&[u("B")], t0 + Duration::from_millis(900)); // A 停
        slots.update(
            &[u("B"), u("C")],
            t0 + Duration::from_millis(1500),
        );
        assert_eq!(
            names(&slots.visible(t0 + Duration::from_millis(1500))),
            vec![(0, "C"), (1, "B")]
        );
    }
}