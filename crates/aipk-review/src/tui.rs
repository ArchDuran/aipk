//! `aipk review` screen (E7-01): one card at a time, keyboard only, fits 80×24.

use crate::session::{vis_name, Item, Queue, Session};
use aipk_core::model::{ClaimType, Severity};
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Normal,
    Reason(String),
    Filter(String),
    Help,
}

pub struct App {
    pub s: Session,
    pub mode: Mode,
    pub quit: bool,
}

/// What the loop has to do outside the screen.
#[derive(Debug, PartialEq)]
pub enum Effect {
    None,
    Edit(String),
}

pub fn type_name(t: ClaimType) -> &'static str {
    match t {
        ClaimType::Fact => "ФАКТ",
        ClaimType::Rule => "ПРАВИЛО",
        ClaimType::Pitfall => "ПОДВОДНЫЙ КАМЕНЬ",
        ClaimType::Prohibition => "ЗАПРЕТ",
        ClaimType::PersonRef => "К КОМУ ИДТИ",
        ClaimType::Boundary => "ГРАНИЦА",
    }
}

fn sev(s: Option<Severity>) -> &'static str {
    match s {
        Some(Severity::Critical) => " · критично",
        Some(Severity::High) => " · высокая важность",
        Some(Severity::Medium) => " · средняя важность",
        Some(Severity::Low) => " · низкая важность",
        None => "",
    }
}

impl App {
    pub fn new(s: Session) -> App {
        App {
            s,
            mode: Mode::Normal,
            quit: false,
        }
    }

    pub fn key(&mut self, code: KeyCode) -> Result<Effect> {
        match &mut self.mode {
            Mode::Help => {
                self.mode = Mode::Normal;
                return Ok(Effect::None);
            }
            Mode::Reason(buf) | Mode::Filter(buf) => {
                match code {
                    KeyCode::Char(c) => buf.push(c),
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Esc => self.mode = Mode::Normal,
                    KeyCode::Enter => {
                        let text = buf.clone();
                        let was_reason = matches!(self.mode, Mode::Reason(_));
                        self.mode = Mode::Normal;
                        if was_reason {
                            let _ = self.s.reject(&text);
                        } else {
                            self.s.set_filter(&text);
                        }
                    }
                    _ => {}
                }
                return Ok(Effect::None);
            }
            Mode::Normal => {}
        }
        // errors are shown in the status line; the session keeps going
        let _ = match code {
            KeyCode::Char('a') => self.s.approve(),
            KeyCode::Char('d') => self.s.draft(),
            KeyCode::Char('r') => {
                if self.s.current().is_some() {
                    self.mode = Mode::Reason(String::new());
                }
                Ok(())
            }
            KeyCode::Char('e') => {
                if let Some(t) = self.s.edit_text() {
                    return Ok(Effect::Edit(t));
                }
                Ok(())
            }
            KeyCode::Char('v') => self.s.cycle_visibility(),
            KeyCode::Char('s') | KeyCode::Right => {
                self.s.skip();
                Ok(())
            }
            KeyCode::Char('u') => self.s.undo(),
            KeyCode::Char('t') => {
                self.s.start_batch();
                Ok(())
            }
            KeyCode::Enter => self.s.confirm_batch(),
            KeyCode::Esc => {
                self.s.cancel_batch();
                Ok(())
            }
            KeyCode::Char('/') => {
                self.mode = Mode::Filter(self.s.filter.clone().unwrap_or_default());
                Ok(())
            }
            KeyCode::Char('?') => {
                self.mode = Mode::Help;
                Ok(())
            }
            KeyCode::Tab => {
                self.s.next_queue();
                Ok(())
            }
            KeyCode::Char(c @ '1'..='5') => {
                self.s.set_queue(Queue::ALL[(c as u8 - b'1') as usize]);
                Ok(())
            }
            KeyCode::Char('q') => {
                self.quit = true;
                Ok(())
            }
            _ => Ok(()),
        };
        Ok(Effect::None)
    }
}

fn card(s: &Session, item: &Item) -> Vec<Line<'static>> {
    let mut l: Vec<Line> = Vec::new();
    let field = |l: &mut Vec<Line>, name: &str, v: &Option<String>| {
        if let Some(v) = v {
            l.push(Line::from(vec![
                Span::raw(format!("{name}: ")).dim(),
                Span::raw(v.clone()),
            ]));
        }
    };
    match item {
        Item::Cand(i) => {
            let c = &s.cands[*i];
            l.push(Line::from(vec![
                Span::raw(type_name(c.kind)).bold(),
                Span::raw(format!(
                    "{} · темы: {} · видно: {}",
                    sev(c.severity),
                    c.topics.join(", "),
                    vis_name(s.visibility_of(c))
                ))
                .dim(),
            ]));
            l.push(Line::raw(""));
            l.push(Line::from(
                Span::raw(c.text.clone()).add_modifier(Modifier::BOLD),
            ));
            field(&mut l, "Когда", &c.condition);
            field(&mut l, "Почему", &c.why);
            field(&mut l, "Вместо этого", &c.do_instead);
            l.push(Line::raw(""));
            for q in c.sources.iter().take(3) {
                l.push(Line::from(vec![
                    Span::raw(format!("«{}»", q.quote)).italic(),
                    Span::raw(format!(" — {}", q.src.trim_start_matches("src_"))).dim(),
                ]));
            }
            if c.sources.len() > 3 {
                l.push(Line::raw(format!("…и ещё {} цитат", c.sources.len() - 3)).dim());
            }
            let mut extra = vec![];
            if c.merged > 1 {
                extra.push(format!("встречается {} раз", c.merged));
            }
            if !c.from_senior {
                extra.push("цитата не из ваших сообщений".into());
            }
            if c.confidence < 0.5 {
                extra.push(format!("уверенность {:.0} %", c.confidence * 100.0));
            }
            if !extra.is_empty() {
                l.push(Line::raw(extra.join(" · ")).dim());
            }
            for id in &c.conflicts {
                if let Some(o) = s.cands.iter().find(|x| &x.id == id) {
                    l.push(Line::from(vec![
                        Span::raw("Противоречит: ").red(),
                        Span::raw(o.text.clone()),
                    ]));
                }
            }
        }
        Item::Priority(i) => {
            let p = &s.persona.priorities[*i];
            l.push(Line::raw("ПРИОРИТЕТ (профиль)").bold());
            l.push(Line::raw(""));
            l.push(Line::raw(p.text.clone()).bold());
            l.push(Line::raw(format!("Подтверждения: {}", p.evidence.join(", "))).dim());
        }
        Item::Phrase(p) => {
            l.push(Line::raw("ФИРМЕННАЯ ФРАЗА (профиль)").bold());
            l.push(Line::raw(""));
            l.push(Line::raw(format!("«{p}»")).bold());
            l.push(
                Line::raw(
                    "Двойник будет иногда говорить так. Одобрить, поправить (e) или убрать (r).",
                )
                .dim(),
            );
        }
        Item::Guard(i) => {
            let p = &s.proposals[*i];
            l.push(
                Line::raw(
                    format!("ПРАВИЛО ПРОВЕРКИ ДЕЙСТВИЙ · {:?}", p.guard.decision).to_uppercase(),
                )
                .bold(),
            );
            l.push(Line::raw(""));
            l.push(Line::raw(p.guard.message.clone()).bold());
            l.push(Line::raw(format!(
                "Команда: {}",
                p.guard.when.command.clone().unwrap_or_default()
            )));
            if let Some(u) = &p.guard.when.unless {
                l.push(Line::raw(format!("Кроме: {u}")));
            }
            if p.false_positives > 0 {
                l.push(
                    Line::raw(format!(
                        "Сработает и на обычных командах ({}): {}",
                        p.false_positives,
                        p.examples.join("; ")
                    ))
                    .red(),
                );
            } else {
                l.push(Line::raw("На 1066 обычных командах не срабатывает.").dim());
            }
        }
        Item::Chat(i) => {
            let e = &s.excluded[*i];
            l.push(Line::raw("ИСКЛЮЧЁННЫЙ ЧАТ").bold());
            l.push(Line::raw(""));
            l.push(Line::raw(format!("{} — {} сообщений", e.chat, e.messages)).bold());
            l.push(Line::raw(format!("Причина: {}", e.reason)));
            l.push(Line::raw("a — вернуть в разбор, r — оставить исключённым.").dim());
        }
        Item::Thread(id, reason) => {
            l.push(Line::raw("ЛИЧНЫЙ РАЗГОВОР (по оценке модели)").bold());
            l.push(Line::raw(""));
            l.push(Line::raw(id.clone()));
            l.push(Line::raw(format!("Причина: {reason}")));
            l.push(Line::raw("a — разобрать заново, r — оставить исключённым.").dim());
        }
    }
    l
}

const HELP: &str = "a — одобрить (станет знанием двойника)\n\
e — править в $EDITOR, затем одобрить\n\
r — отклонить (с причиной)\n\
d — одобрить как черновик\n\
v — видимость: всем / команде / ограниченно / секрет\n\
s или → — пропустить\n\
u — отменить последнее действие\n\
t — тема целиком: проверить 5 карточек темы, остальные одобрить разом\n\
/ — фильтр по теме\n\
Tab, 1–5 — очереди: знания, противоречия, личность, правила, исключённое\n\
q — выйти (всё уже сохранено)\n\n\
Любая клавиша — назад.";

pub fn draw(f: &mut Frame, app: &App) {
    let s = &app.s;
    let [head, tabs, body, status, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .areas(f.area());
    let left = s.total_left();
    let eta = s
        .median()
        .map(|m| {
            format!(
                " · медиана {m:.0} с · осталось ~{:.0} мин",
                m * left as f32 / 60.0
            )
        })
        .unwrap_or_default();
    f.render_widget(
        Paragraph::new(format!("aipk review · {} · осталось {left}{eta}", s.owner)).bold(),
        head,
    );
    let mut spans = vec![];
    for (i, q) in Queue::ALL.iter().enumerate() {
        let n = s.items(*q).len();
        let t = format!(" {} {} {} ", i + 1, q.title(), n);
        spans.push(if *q == s.queue {
            Span::raw(t).reversed()
        } else {
            Span::raw(t)
        });
    }
    f.render_widget(Paragraph::new(Line::from(spans)), tabs);
    let block = Block::default().borders(Borders::TOP);
    let content = if app.mode == Mode::Help {
        HELP.lines().map(|l| Line::raw(l.to_string())).collect()
    } else {
        match s.current() {
            Some(item) => card(s, &item),
            None => vec![Line::raw(match s.queue {
                Queue::Candidates if s.batch.is_some() => "Выборка пройдена.".to_string(),
                _ => format!(
                    "В очереди «{}» пусто. Tab — следующая очередь, q — выход.",
                    s.queue.title()
                ),
            })],
        }
    };
    f.render_widget(
        Paragraph::new(content)
            .block(block)
            .wrap(Wrap { trim: false }),
        body,
    );
    let st = match &app.mode {
        Mode::Reason(b) => format!("Причина отказа: {b}▏ (Enter — готово, Esc — отмена)"),
        Mode::Filter(b) => format!("Тема: {b}▏ (Enter — применить, пусто — снять)"),
        _ => s.status.clone(),
    };
    f.render_widget(Paragraph::new(st).style(Style::default().yellow()), status);
    f.render_widget(
        Paragraph::new("a одобрить  e править  r отклонить  d черновик  v видимость  s дальше\nu отменить  t тема целиком  / фильтр  Tab очередь  ? помощь  q выход")
            .dim(),
        foot,
    );
}

fn edit_external(text: &str, dir: &Path) -> Result<String> {
    let path = dir.join("review-edit.yaml");
    std::fs::write(&path, text)?;
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let mut parts = editor.split_whitespace();
    let status = std::process::Command::new(parts.next().unwrap_or("vi"))
        .args(parts)
        .arg(&path)
        .status()?;
    let out = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    if !status.success() {
        anyhow::bail!("редактор завершился с ошибкой");
    }
    Ok(out)
}

/// The interactive loop.
pub fn run(root: &Path) -> Result<()> {
    let mut app = App::new(Session::open(root)?);
    if app.s.total_left() == 0 {
        println!("Ревьюить нечего: кандидатов нет или все решены. Сначала `aipk extract`.");
        return Ok(());
    }
    let mut term = ratatui::init();
    let result = (|| -> Result<()> {
        app.s.card_shown();
        while !app.quit {
            term.draw(|f| draw(f, &app))?;
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                    break;
                }
                if let Effect::Edit(text) = app.key(k.code)? {
                    ratatui::restore();
                    let edited = edit_external(&text, &aipk_ingest::staging(root));
                    term = ratatui::init();
                    match edited {
                        Ok(t) => {
                            let _ = app.s.apply_edit(&t);
                        }
                        Err(e) => app.s.status = format!("{e:#}"),
                    }
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    result?;
    let decided = app.s.cands.iter().filter(|c| c.review.is_some()).count();
    println!(
        "Решено {decided} из {} кандидатов{}. Дальше: `aipk build`.",
        app.s.cands.len(),
        app.s
            .median()
            .map(|m| format!(", медиана {m:.1} с на карточку"))
            .unwrap_or_default()
    );
    Ok(())
}
