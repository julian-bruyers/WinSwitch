use super::*;

impl App {
    pub(super) fn key(&mut self, key: KeyEvent) -> Result<bool> {
        if self.job.is_some() {
            return Ok(false);
        }
        let code = match key.code {
            KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
            v => v,
        };
        if code == KeyCode::Char('q')
            || (code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            if self.owner
                && let Some(j) = &self.saved
            {
                let id = j.id.clone();
                self.help = false;
                self.launch(move || {
                    controller::stop(&id)?;
                    Ok(Outcome::Stopped)
                });
                return Ok(false);
            }
            return Ok(true);
        }
        if code == KeyCode::Char('?') {
            self.help = !self.help;
            return Ok(false);
        }
        if self.help {
            if matches!(code, KeyCode::Esc | KeyCode::Enter) {
                self.help = false;
            }
            return Ok(false);
        }
        self.message.clear();
        if let Some(record) = self.saved.clone() {
            match code {
                KeyCode::Char('r') => {
                    self.details = None;
                    self.launch(move || {
                        controller::renew(&record)?;
                        Ok(Outcome::Message("DHCP renewal queued.".into()))
                    });
                }
                KeyCode::Esc => self.details = None,
                KeyCode::Char('d') if self.details.is_some() => self.details = None,
                KeyCode::Char('d') => {
                    if let Some(id) = record.session.bridge {
                        self.launch(move||{
                        let d=crate::diagnostics::dhcp(&id)?;
                        let filters=d["active_bindings"].as_array().into_iter().flatten().filter_map(|s|s.as_str()).collect::<Vec<_>>().join(", ");
                        Ok(Outcome::Diagnostics(format!("DHCP client running  {}    IPv4 bound  {}\nLast DHCP event  {}\nBindings  {filters}",d["client_running"],d["ipv4_bound"],d["recent_errors_for_mac"][0])))
                    })
                    }
                }
                _ => self.move_selection(code),
            }
            return Ok(false);
        }
        match self.step {
            Step::Devices => match code {
                KeyCode::Char('u') => {
                    if let Some(row) = self.adapters.get(self.selected).filter(|r| r.enabled) {
                        self.profile.select_uplink(row.guid.clone());
                    }
                }
                KeyCode::Char(' ') => {
                    if let Some(row) = self.adapters.get(self.selected) {
                        if self.profile.uplink == row.guid {
                            self.profile.uplink.clear();
                        } else if row.enabled || self.profile.ports.contains(&row.guid) {
                            self.profile.toggle(row.guid.clone());
                        }
                    }
                }
                KeyCode::Enter => {
                    self.check()?;
                    self.step = Step::Mode;
                }
                _ => self.move_selection(code),
            },
            Step::Mode => match code {
                KeyCode::Up => self.mode = self.mode.next().next(),
                KeyCode::Down | KeyCode::Char(' ') => self.mode = self.mode.next(),
                KeyCode::Esc => self.step = Step::Devices,
                KeyCode::Enter => {
                    self.check()?;
                    self.step = Step::Review;
                }
                _ => {}
            },
            Step::Review => match code {
                KeyCode::Esc => self.step = Step::Mode,
                KeyCode::Enter => return self.confirm(),
                _ => {}
            },
        }
        Ok(false)
    }

    fn move_selection(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.adapters.len().saturating_sub(1))
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn press(a: &mut App, key: KeyCode) {
        assert!(!a.key(KeyEvent::new(key, KeyModifiers::NONE)).unwrap())
    }
    #[test]
    fn narrow_review_cannot_hide_ports() {
        let a = App::default();
        assert!(!home::review_fits(&a, 46, 16));
        assert!(home::review_fits(&a, 80, 24));
    }

    #[test]
    fn workflow_preserves_roles_and_mode_on_back() {
        let mut a = App {
            adapters: (1..=2)
                .map(|i| Adapter {
                    guid: format!("{{00000000-0000-0000-0000-{i:012}}}"),
                    enabled: true,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert!(
            a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .is_err()
        );
        press(&mut a, KeyCode::Char('u'));
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Char(' '));
        for removed in "cmsxdrb".chars() {
            press(&mut a, KeyCode::Char(removed));
        }
        assert_eq!(a.mode, Mode::Temporary);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.step, Step::Mode);
        press(&mut a, KeyCode::Down);
        assert_eq!(a.mode, Mode::Background);
        press(&mut a, KeyCode::Char(' '));
        assert_eq!(a.mode, Mode::Autostart);
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.step, Step::Review);
        press(&mut a, KeyCode::Char('?'));
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.step, Step::Review);
        press(&mut a, KeyCode::Esc);
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.step, Step::Devices);
        assert_eq!(a.mode, Mode::Background);
        assert_eq!(a.profile.ports.len(), 1);
        assert!(
            a.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
                .unwrap()
        );
    }
}
