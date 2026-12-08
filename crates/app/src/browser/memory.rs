//! WebView2 memory usage targets for active and background tabs.

use manul_engine::MemoryLevel;

use super::Browser;

fn memory_level(id: i32, active: i32) -> MemoryLevel {
    if id == active {
        MemoryLevel::Normal
    } else {
        MemoryLevel::Low
    }
}

impl Browser {
    pub(super) fn apply_memory_levels(&self, active: i32, previous: i32) {
        let changed = (previous != active).then_some(previous);
        for id in changed.into_iter().chain([active]) {
            if let Some(view) = self.views.get(&id)
                && let Err(error) = view.view.set_memory_level(memory_level(id, active))
            {
                eprintln!("Manul: setting memory target for tab {id}: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_reverses_the_memory_targets() {
        for (active, background) in [(1, 2), (2, 1)] {
            assert!(matches!(memory_level(active, active), MemoryLevel::Normal));
            assert!(matches!(memory_level(background, active), MemoryLevel::Low));
        }
    }
}
