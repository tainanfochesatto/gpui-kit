use super::*;
use crate::input::EditorMode;
use std::ops::Range;

use lsp_types::{CompletionItem, Hover};

#[derive(Clone, Debug, Default)]
pub struct CompletionMenuState {
    pub open: bool,
    pub trigger_start_offset: Option<usize>,
    pub query: String,
    pub items: Vec<CompletionItem>,
    revision: u64,
}

impl CompletionMenuState {
    /// Bumped whenever the content changes.
    ///
    /// A renderer that mirrors this menu compares revisions to decide whether
    /// to rebuild, so it never has to compare the item list itself.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Clone, Debug, Default)]
pub struct CodeActionMenuState {
    pub open: bool,
    pub items: Vec<CodeActionItem>,
    revision: u64,
}

impl CodeActionMenuState {
    /// Bumped whenever the content changes. See [`CompletionMenuState::revision`].
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Clone, Debug)]
pub struct HoverPopoverState {
    pub symbol_range: Range<usize>,
    pub hover: Hover,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ContextMenuContent {
    pub(crate) completion: CompletionMenuState,
    pub(crate) code_action: CodeActionMenuState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputOverlayKind {
    Completion,
    CodeAction,
}

impl InputBaseState<EditorMode> {
    pub fn present_completion_items(
        &mut self,
        trigger_start_offset: usize,
        query: impl Into<String>,
        items: Vec<CompletionItem>,
        cx: &mut Context<Self>,
    ) {
        self.extras
            .context_menu_content
            .completion
            .trigger_start_offset = Some(trigger_start_offset);
        self.extras.context_menu_content.completion.query = query.into();
        self.extras.context_menu_content.completion.items = items;
        self.extras.context_menu_content.completion.open =
            !self.extras.context_menu_content.completion.items.is_empty();
        self.extras.context_menu_content.completion.bump();
        cx.notify();
    }

    pub fn present_code_actions(&mut self, items: Vec<CodeActionItem>, cx: &mut Context<Self>) {
        self.extras.context_menu_content.code_action.items = items;
        self.extras.context_menu_content.code_action.open = !self
            .extras
            .context_menu_content
            .code_action
            .items
            .is_empty();
        self.extras.context_menu_content.code_action.bump();
        cx.notify();
    }

    pub fn present_hover(
        &mut self,
        symbol_range: Range<usize>,
        hover: Hover,
        cx: &mut Context<Self>,
    ) {
        self.extras.hover_popover = Some(HoverPopoverState {
            symbol_range,
            hover,
        });
        cx.notify();
    }

    pub fn present_diagnostic(
        &mut self,
        diagnostic: crate::input::DiagnosticEntry,
        cx: &mut Context<Self>,
    ) {
        self.diagnostic_popover = Some(Rc::new(diagnostic));
        cx.notify();
    }

    pub fn clear_diagnostic_popover(&mut self, cx: &mut Context<Self>) {
        if self.diagnostic_popover.take().is_some() {
            cx.notify();
        }
    }

    pub fn route_overlay_action(
        &mut self,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.handle_action_for_context_menu(action, window, cx)
    }

    pub fn set_overlay_action_handler(
        &mut self,
        handler: impl Fn(
            InputOverlayKind,
            Box<dyn gpui::Action>,
            &mut Window,
            &mut Context<InputBaseState<EditorMode>>,
        ) -> bool
        + 'static,
    ) {
        self.overlay_action_handler = Some(Rc::new(handler));
    }

    pub fn has_overlay_action_handler(&self) -> bool {
        self.overlay_action_handler.is_some()
    }

    pub fn dismiss_completion_overlay(&mut self, cx: &mut Context<Self>) {
        if self.extras.context_menu_content.completion.open {
            self.extras.context_menu_content.completion.open = false;
            cx.notify();
        }
    }

    pub fn dismiss_code_action_overlay(&mut self, cx: &mut Context<Self>) {
        if self.extras.context_menu_content.code_action.open {
            self.extras.context_menu_content.code_action.open = false;
            cx.notify();
        }
    }

    pub fn insert_completion(
        &mut self,
        item: &CompletionItem,
        fallback_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let provider = self.extras.lsp.completion_provider.clone();
        let resolving = provider
            .as_ref()
            .and_then(|provider| provider.resolve_completion(item, cx));
        let before = self.text.clone();
        let start = self.insert_completion_item(item, fallback_range, window, cx);
        let Some(provider) = provider else {
            return;
        };
        let Some(resolving) = resolving else {
            provider.completion_accepted(item, window, cx);
            return;
        };
        // Lime Code: the import a TypeScript completion adds only comes
        // with the resolved item. It goes in when that comes, as VSCode
        // does: only edits before the completion, and only if the text
        // before it is still what their positions are in. When nothing was
        // typed meanwhile it joins the completion's undo step, so one undo
        // takes both back, as when VSCode has the import before accepting.
        let inserted = self.text.clone();
        let had_edits = item
            .additional_text_edits
            .as_ref()
            .is_some_and(|edits| !edits.is_empty());
        let original = item.clone();
        self.extras.lsp._completion_resolve_task = cx.spawn_in(window, async move |this, cx| {
            let resolved = resolving.await.ok();
            _ = this.update_in(cx, |this, window, cx| {
                let item = resolved.unwrap_or(original);
                let edits: Vec<lsp_types::TextEdit> = item
                    .additional_text_edits
                    .iter()
                    .flatten()
                    .filter(|_| !had_edits)
                    .filter(|edit| before.position_to_offset(&edit.range.end) <= start)
                    .cloned()
                    .collect();
                let unchanged = start <= this.text.len()
                    && this.text.slice(0..start).to_string() == before.slice(0..start).to_string();
                if !edits.is_empty() && unchanged {
                    let join = this.text == inserted;
                    this.apply_text_edits_joined(&edits, join, window, cx);
                }
                provider.completion_accepted(&item, window, cx);
            });
        });
    }

    /// Inserts `item`, with the `additionalTextEdits` it has; returns where
    /// the text it replaced started.
    fn insert_completion_item(
        &mut self,
        item: &CompletionItem,
        fallback_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let mut range = fallback_range;
        let mut new_text = item.label.clone();
        if let Some(edit) = item.text_edit.as_ref() {
            match edit {
                lsp_types::CompletionTextEdit::Edit(edit) => {
                    new_text.clone_from(&edit.new_text);
                    range = self.text.position_to_offset(&edit.range.start)
                        ..self.text.position_to_offset(&edit.range.end);
                }
                lsp_types::CompletionTextEdit::InsertAndReplace(edit) => {
                    new_text.clone_from(&edit.new_text);
                    range = self.text.position_to_offset(&edit.replace.start)
                        ..self.text.position_to_offset(&edit.replace.end);
                }
            }
        } else if let Some(insert_text) = item.insert_text.as_ref() {
            new_text.clone_from(insert_text);
            range = range.end..range.end;
        }
        // Lime Code: the item's `additionalTextEdits` (a PHP or TypeScript
        // auto-import: `use App\Models\User;` at the top) are applied with
        // it, as one edit that one undo takes back, like VSCode. Their
        // positions are in the text before the completion, as the protocol
        // says; one overlapping the completion, or an earlier one, is
        // dropped (the protocol forbids it).
        let additional = self.additional_completion_edits(item, &range);
        self.completion_inserting = true;
        if additional.is_empty() {
            let range = self.range_to_utf16(&range);
            self.replace_text_in_range_silent(Some(range), &new_text, window, cx);
        } else {
            let mut edits = Vec::with_capacity(additional.len() + 1);
            edits.push((range.clone(), new_text.clone()));
            edits.extend(additional);
            self.replace_text_in_ranges(&edits, window, cx);
            // The batch leaves a caret at the end of each edit: one, at the
            // end of the completion, where it would be without the imports.
            let shift: isize = edits[1..]
                .iter()
                .filter(|(other, _)| other.start < range.start)
                .map(|(other, text)| text.len() as isize - other.len() as isize)
                .sum();
            let caret = ((range.start as isize + shift).max(0) as usize + new_text.len())
                .min(self.text.len());
            self.set_selected_range(caret..caret, cx);
        }
        self.completion_inserting = false;
        self.focus(window, cx);
        range.start
    }

    /// Lime Code: `item`'s `additionalTextEdits` as byte ranges, without any
    /// that overlaps the completion's `range` or one kept before it.
    fn additional_completion_edits(
        &self,
        item: &CompletionItem,
        range: &Range<usize>,
    ) -> Vec<(Range<usize>, String)> {
        let mut kept: Vec<(Range<usize>, String)> = Vec::new();
        for edit in item.additional_text_edits.iter().flatten() {
            let start = self.text.position_to_offset(&edit.range.start);
            let end = self.text.position_to_offset(&edit.range.end).max(start);
            let overlaps = |other: &Range<usize>| start < other.end && other.start < end;
            let touches_insertion = |other: &Range<usize>| {
                // Two insertions at one place have no order to apply in.
                start == end && other.start == other.end && start == other.start
            };
            if overlaps(range)
                || touches_insertion(range)
                || kept
                    .iter()
                    .any(|(other, _)| overlaps(other) || touches_insertion(other))
            {
                continue;
            }
            kept.push((start..end, edit.new_text.clone()));
        }
        kept
    }

    #[doc(hidden)]
    pub fn completion_menu_state(&self) -> &CompletionMenuState {
        &self.extras.context_menu_content.completion
    }

    #[doc(hidden)]
    pub fn code_action_menu_state(&self) -> &CodeActionMenuState {
        &self.extras.context_menu_content.code_action
    }

    pub fn hover_popover(&self) -> Option<&HoverPopoverState> {
        self.extras.hover_popover.as_ref()
    }

    pub fn dismiss_lsp_overlays(&mut self, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        self.clear_hover_state(cx);
    }
}
