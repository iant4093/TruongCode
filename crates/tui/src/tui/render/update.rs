//! Draw the whole decision before arming it. Never render feed URLs,
//! signature comments, executables, project strings or OS diagnostics.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::{
    cli::CLI_VERSION,
    tui::app::update::{Menu, Phase},
};

pub(super) fn draw(frame: &mut Frame, menu: &Menu) -> bool {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(65);
    let columns = usize::from(width.saturating_sub(4).max(1));
    let theme = Theme::default();
    let accent = Style::new().fg(theme.accent);
    let text = Style::new().fg(theme.text);
    let warn = Style::new().fg(theme.warning);
    let mut lines = render_text_block(
        &format!("Running TruongCode CLI {CLI_VERSION}"),
        columns,
        text,
        &[],
    );
    lines.push(Line::default());
    let (message,style,action)=match &menu.phase{
        Phase::Checking=>("Checking GitHub for a new release…".into(),accent,None),
        Phase::Current=>("This CLI is up to date.".into(),text,None),
        Phase::Available(v)=>(format!("Update to {v}? Verify the signature and replace this CLI only. Your chats, settings and desktop app stay in place."),text,Some(("Skip","Update"))),
        Phase::Installing(v)=>(format!("Downloading, verifying and installing {v}… Keep this terminal open."),accent,None),
        Phase::Installed{version,cleanup}=>{
            let extra=if *cleanup {" The previous image may need removal after exit."}else{""};
            (format!("Installed {version}. Exit and run opencode-rs again to use it.{extra}"),text,Some(("Keep working","Exit…")))
        }
        Phase::Failed(message)=>(message.to_string(),warn,None),
    };
    lines.extend(render_text_block(&message, columns, style, &[]));
    if let Some((skip, apply)) = action {
        lines.push(Line::default());
        let row = if menu.selected {
            format!("  {skip}    › {apply}")
        } else {
            format!("› {skip}      {apply}")
        };
        lines.extend(render_text_block(&row, columns, accent, &[]));
        lines.extend(render_text_block(
            "← → Choose · Enter Confirm · Esc Close",
            columns,
            text,
            &[],
        ));
    } else if !matches!(menu.phase, Phase::Installing(_)) {
        lines.push(Line::default());
        lines.extend(render_text_block("Esc Close", columns, accent, &[]));
    }
    if width < 29
        || lines.len() + 2 > usize::from(area.height)
        || lines.iter().any(|line| line.width() > columns)
    {
        let fallback = if matches!(menu.phase, Phase::Installing(_)) {
            "Installing CLI update…"
        } else {
            "Resize for CLI update · Esc Close"
        };
        frame.render_widget(Paragraph::new(fallback).style(warn), area);
        return false;
    }
    let rect = centered_rect(area, width, lines.len() as u16 + 2);
    let block = modal_block("CLI update".to_owned(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
    true
}
