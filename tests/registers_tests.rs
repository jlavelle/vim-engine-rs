use std::cell::RefCell;
use std::rc::Rc;

use vim_engine_rs::registers::{
    Clipboard, ReadOnlyName, RegisterKind, RegisterValue, Registers, memory_register_store,
};

fn value(text: &str, kind: RegisterKind) -> RegisterValue {
    RegisterValue::new(text, kind)
}

fn appended_by_set(existing: RegisterValue, appended: RegisterValue) -> Option<RegisterValue> {
    let mut registers = Registers::default();
    registers.set('a', existing, false);
    registers.set('A', appended, false);
    registers.get('a', false)
}

#[test]
fn setting_an_uppercase_register_appends_as_vims_let_and_setreg_do() {
    use RegisterKind::{Block, Char, Line};
    assert_eq!(
        appended_by_set(value("ab", Char), value("cd", Char)),
        Some(value("abcd", Char))
    );
    assert_eq!(
        appended_by_set(value("ab", Char), value("cd", Line)),
        Some(value("abcd", Line))
    );
    assert_eq!(
        appended_by_set(value("ab", Line), value("cd", Char)),
        Some(value("ab\ncd", Char))
    );
    assert_eq!(
        appended_by_set(value("ab", Char), value("z\nw", Block).with_width(1)),
        Some(value("ab\nz\nw", Block).with_width(1))
    );
    assert_eq!(
        appended_by_set(
            value("xxxx", Block).with_width(4),
            value("z", Block).with_width(1)
        ),
        Some(value("xxxx\nz", Block).with_width(1))
    );
    assert_eq!(
        appended_by_set(value("x\nyy", Block).with_width(2), value("cd", Line)),
        Some(value("x\nyy\ncd", Line))
    );
}

fn appended_by_yank(existing: RegisterValue, appended: RegisterValue) -> Option<RegisterValue> {
    let mut registers = Registers::default();
    registers.yank(Some('a'), existing, false);
    registers.yank(Some('A'), appended, false);
    registers.get('a', false)
}

#[test]
fn yanking_into_an_uppercase_register_keeps_the_registers_type_unless_the_text_is_linewise() {
    use RegisterKind::{Block, Char, Line};
    assert_eq!(
        appended_by_yank(value("ab", Char), value("z\nw", Block).with_width(1)),
        Some(value("abz\nw", Char))
    );
    assert_eq!(
        appended_by_yank(value("ab", Line), value("cd", Char)),
        Some(value("ab\ncd", Line))
    );
    assert_eq!(
        appended_by_yank(value("x\nyy", Block).with_width(2), value("cd", Char)),
        Some(value("x\nyy\ncd", Block).with_width(2))
    );
    assert_eq!(
        appended_by_yank(value("ab", Char), value("cd", Line)),
        Some(value("ab\ncd", Line))
    );
}

#[derive(Clone, Default)]
struct SharedClipboard {
    text: Rc<RefCell<Option<String>>>,
    readable: bool,
}

impl Clipboard for SharedClipboard {
    fn read(&self) -> Option<String> {
        self.readable.then(|| self.text.borrow().clone()).flatten()
    }

    fn write(&mut self, text: &str) {
        *self.text.borrow_mut() = Some(text.to_owned());
    }
}

#[test]
fn text_with_no_register_reaches_the_clipboard_under_unnamedplus_and_an_explicit_register_does_not()
{
    let clipboard = SharedClipboard::default();
    let written = clipboard.text.clone();
    let mut registers = Registers::new(Box::new(clipboard));
    registers.yank(Some('a'), value("kept", RegisterKind::Char), true);
    assert_eq!(*written.borrow(), None);
    registers.yank(None, value("line", RegisterKind::Line), true);
    assert_eq!(written.borrow().as_deref(), Some("line\n"));
    registers.delete(None, value("gone", RegisterKind::Char), true, false, true);
    assert_eq!(written.borrow().as_deref(), Some("gone"));
}

#[test]
fn a_clipboard_that_cannot_be_read_back_gives_the_text_with_its_type() {
    let clipboard = SharedClipboard::default();
    let mut registers = Registers::new(Box::new(clipboard));
    let block = value("a\nb", RegisterKind::Block).with_width(1);
    registers.yank(None, block.clone(), true);
    assert_eq!(registers.get('+', true), Some(block.clone()));
    assert_eq!(registers.get('"', true), Some(block));
}

#[test]
fn a_clipboard_changed_elsewhere_wins_over_the_cached_value() {
    let clipboard = SharedClipboard {
        readable: true,
        ..SharedClipboard::default()
    };
    let outside = clipboard.text.clone();
    let mut registers = Registers::new(Box::new(clipboard));
    registers.yank(None, value("mine", RegisterKind::Char), true);
    assert_eq!(
        registers.get('+', true),
        Some(value("mine", RegisterKind::Char))
    );
    *outside.borrow_mut() = Some("theirs\n".to_owned());
    assert_eq!(
        registers.get('+', true),
        Some(value("theirs", RegisterKind::Line))
    );
    assert_eq!(
        registers.get('"', true),
        Some(value("theirs", RegisterKind::Line))
    );
}

#[test]
fn deletes_fill_the_numbered_and_small_delete_registers_as_vim_does() {
    let mut registers = Registers::default();
    for text in ["one", "two", "three"] {
        registers.delete(None, value(text, RegisterKind::Line), false, false, false);
    }
    registers.delete(None, value("w", RegisterKind::Char), true, false, false);
    let text_of = |name| registers.get(name, false).map(|v| v.text);
    assert_eq!(text_of('1').as_deref(), Some("three"));
    assert_eq!(text_of('2').as_deref(), Some("two"));
    assert_eq!(text_of('3').as_deref(), Some("one"));
    assert_eq!(text_of('-').as_deref(), Some("w"));
    assert_eq!(text_of('"').as_deref(), Some("w"));
}

#[test]
fn recording_into_an_uppercase_register_appends_and_the_unnamed_register_stays_put() {
    let mut registers = Registers::default();
    registers.yank(None, value("yanked", RegisterKind::Char), false);
    registers.record('q', "ab");
    registers.record('Q', "cd");
    assert_eq!(
        registers.get('q', false),
        Some(value("abcd", RegisterKind::Char))
    );
    assert_eq!(
        registers.get('"', false),
        Some(value("yanked", RegisterKind::Char))
    );
    registers.record('0', "x");
    registers.record('"', "y");
    assert_eq!(
        registers.get('0', false),
        Some(value("y", RegisterKind::Char))
    );
}

#[test]
fn engines_given_the_same_store_share_writable_registers_but_not_read_only_ones() {
    let store = memory_register_store();
    let mut first = Registers::with_store(Box::<SharedClipboard>::default(), store.clone());
    let second = Registers::with_store(Box::<SharedClipboard>::default(), store);
    first.yank(None, value("shared", RegisterKind::Char), false);
    first.set_read_only(ReadOnlyName::Colon, "w");
    assert_eq!(
        second.get('0', false),
        Some(value("shared", RegisterKind::Char))
    );
    assert_eq!(
        second.get('"', false),
        Some(value("shared", RegisterKind::Char))
    );
    assert_eq!(second.get(':', false), None);
    assert_eq!(first.get(':', false), Some(value("w", RegisterKind::Char)));
}
