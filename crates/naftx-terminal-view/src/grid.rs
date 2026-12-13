use crate::{TerminalEvent, TerminalTheme};
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    term::{Config, Osc52},
    vte::ansi::{Processor, Rgb},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Default)]
pub(crate) struct Listener(Rc<RefCell<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if matches!(
            event,
            Event::Title(_)
                | Event::ResetTitle
                | Event::Bell
                | Event::PtyWrite(_)
                | Event::ColorRequest(..)
                | Event::TextAreaSizeRequest(_)
        ) {
            self.0.borrow_mut().push(event);
        }
    }
}

#[derive(Clone, Copy)]
struct Size(u16, u16);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0.into()
    }
    fn screen_lines(&self) -> usize {
        self.1.into()
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}

pub(crate) struct Grid {
    pub term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    measured: bool,
}

impl Grid {
    pub fn new(limit: usize) -> Self {
        let config = Config {
            scrolling_history: limit,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let listener = Listener::default();
        Self {
            term: Term::new(config, &Size(80, 24), listener.clone()),
            parser: Processor::new(),
            listener,
            measured: false,
        }
    }

    pub fn feed(&mut self, data: &[u8]) {
        self.parser.advance(&mut self.term, data);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> Option<TerminalEvent> {
        let size = Size(cols.max(2), rows.max(1));
        if self.measured
            && self.term.columns() == size.columns()
            && self.term.screen_lines() == size.screen_lines()
        {
            return None;
        }
        self.measured = true;
        self.term.resize(size);
        Some(TerminalEvent::Resize {
            cols: size.0,
            rows: size.1,
        })
    }

    pub fn events(&self, theme: &TerminalTheme, width: u16, height: u16) -> Vec<TerminalEvent> {
        self.listener
            .0
            .borrow_mut()
            .drain(..)
            .map(|event| match event {
                Event::Title(s) => TerminalEvent::Title(Some(s)),
                Event::ResetTitle => TerminalEvent::Title(None),
                Event::Bell => TerminalEvent::Bell,
                Event::PtyWrite(text) => TerminalEvent::Input(text.into_bytes()),
                Event::ColorRequest(index, answer) => {
                    let [_, r, g, b] = theme.indexed(index, self.term.colors()).to_be_bytes();
                    TerminalEvent::Input(answer(Rgb { r, g, b }).into_bytes())
                }
                Event::TextAreaSizeRequest(answer) => TerminalEvent::Input(
                    answer(WindowSize {
                        num_cols: self.term.columns() as u16,
                        num_lines: self.term.screen_lines() as u16,
                        cell_width: width,
                        cell_height: height,
                    })
                    .into_bytes(),
                ),
                _ => unreachable!("filtered by Listener"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        index::{Point, Side},
        selection::{Selection, SelectionType},
        term::{TermMode, cell::Flags},
        vte::ansi::{Color, NamedColor},
    };

    #[test]
    fn streaming_and_alt_screen() {
        let mut grid = Grid::new(0);
        grid.feed(b"\x1b[1;3");
        grid.feed(b"1m\xc3");
        grid.feed(b"\xa9");
        let p: Point = Point::new(0usize.into(), 0usize.into());
        let cell = &grid.term.grid()[p];
        assert_eq!(cell.c, 'é');
        assert!(cell.flags.contains(Flags::BOLD));
        assert_eq!(cell.fg, Color::Named(NamedColor::Red));
        grid.feed(b"\x1b[?1049h\x1b[?1h\x1b[?2004h");
        assert!(
            grid.term
                .mode()
                .contains(TermMode::ALT_SCREEN | TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE)
        );
        grid.feed(b"\x1b[?1049l");
        assert_eq!(grid.term.grid()[p].c, 'é');
    }

    #[test]
    fn selection_and_scrollback() {
        let mut grid = Grid::new(2);
        grid.resize(10, 2);
        grid.feed(b"a\r\nb\r\nc\r\nd\r\nhello");
        assert_eq!(grid.term.history_size(), 2);
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(1.into(), 1.into()),
            Side::Left,
        );
        selection.update(Point::new(1.into(), 3.into()), Side::Right);
        grid.term.selection = Some(selection);
        assert_eq!(grid.term.selection_to_string().as_deref(), Some("ell"));
    }

    #[test]
    fn dimensions_and_osc_events() {
        let mut grid = Grid::new(10);
        assert_eq!(
            grid.resize(80, 24),
            Some(TerminalEvent::Resize { cols: 80, rows: 24 })
        );
        assert_eq!(grid.resize(80, 24), None);
        assert_eq!(
            grid.resize(20, 8),
            Some(TerminalEvent::Resize { cols: 20, rows: 8 })
        );
        grid.feed(b"\x1b]2;sample\x07\x07\x1b[6n");
        assert_eq!(
            grid.events(&TerminalTheme::default(), 8, 16),
            [
                TerminalEvent::Title(Some("sample".into())),
                TerminalEvent::Bell,
                TerminalEvent::Input(b"\x1b[1;1R".to_vec())
            ]
        );
    }
}
