# daybar

Your calendar in the macOS menu bar. Rust + [GPUI](https://www.gpui.rs/), sibling of
[claudebar](https://github.com/gautham-v/claudebar).

<img src="docs/screenshot.png" width="480" alt="daybar: the menu bar item and its popover, with one event expanded">

The menu bar shows today's date in a calendar glyph. Click it for a month grid with a dot on
every day that has something on it, and the selected day's events, read from Calendar.app, so
whatever is synced there shows up, Google Calendar included. Click an event to open it in place:
location, who else is on it, and a **Join** button when there is a Zoom, Meet, Teams or Webex
link. No account, no config, no Dock icon.

## Install

```sh
brew install --cask gautham-v/tap/daybar
```

The build is signed and notarized. On first launch macOS asks for calendar access. Then turn on
**Launch at login** from the `···` menu. The same `Daybar-<version>.zip` is on the
[releases page](https://github.com/gautham-v/daybar/releases) if you would rather skip Homebrew.

From source, with Rust and Xcode installed:

```sh
make install   # builds Daybar.app, copies it to /Applications, launches it
```

`make run` builds and launches from `target/` instead; `cargo run --example popover_preview`
and `--example clocks_preview` show the two panels over stub data, and
`DAYBAR_STUB=1 target/Daybar.app/Contents/MacOS/daybar` runs the real bundle over it. Without
Xcode (Command Line Tools only) the Makefile builds with `--features runtime_shaders`; pass that
to `cargo run` yourself.

## World clocks and low battery

Two more items sit beside the calendar, so the World Clock and Batteries widgets can go. Each has
a switch in the `···` menu.

The globe opens a panel with one row per city: the time there, how far it is from you, and a bar
with its 9 to 6 laid on your own day. Drag a bar (or press `←` `→`) to see every city at another
time of day. Type a city name to add it; `×` removes one.

The battery item is only in the menu bar while the Mac or an accessory is under 20% and not
charging, and shows which one. It can only show devices that report a level to macOS, the same
ones the Batteries widget lists.

## Next meeting, Slack and recent docs

Three more switches in the `···` menu.

**Next meeting in menu bar** (on by default) writes the next timed event of today beside the
date: `Maya 10:30`, then `Maya in 8m` for its last 15 minutes, and no text once nothing is
left today. Your own name is dropped from titles like `You / Maya`.

**Slack messages waiting** shows a `#` with a red dot only while Slack has direct messages or
mentions unread; other channel activity shows nothing. Click it to open Slack. It reads the
badge on Slack's Dock icon, so it needs no sign-in and Slack has to be running.

The badge is only a count. To see who is waiting and have replies drafted, name a command of
your own: `defaults write com.gauthamv.daybar SlackCommand "~/bin/my-helper slack"`. A click
then opens a menu with one row per message and a **Draft** on each, plus **Draft all**. Daybar
never talks to Slack itself; it runs your command and shows what it prints:

- `<command> list <count>` prints `{"messages":[{"id","who","where","text","url","draft"}]}`.
  `id` and `who` are required; `draft` is a reply already written. `<count>` is the badge.
- `<command> draft <id>` writes a reply to that message and prints `{"draft":"…"}`.

The list is asked for when the badge changes, at most once a minute. While a draft is being
written the dot becomes a ring, and a pencil once drafts are ready. A row with a draft opens
its `url`; use a `slack://channel?team=…&id=…&message=…` link there, because the Slack app does
not go to a conversation from an `https` link.

**Recent Google Docs** adds a menu of the last eight documents, sheets, slides and forms you
opened, newest first; a click opens one in the default browser. The list is read from Firefox
on this machine (the profile used most recently): its history, and its open tabs, so going
back to a document in a tab that is already open counts too. Documents opened in other
browsers are not in it. A browser opens a link from another app in a new tab even when the document is
already open. To avoid that, set
`defaults write com.gauthamv.daybar DocsTabMarker <word>`: links are then opened as
`<url>#<word>`, which a browser-side hook can recognise and switch to the open tab.

## Prep and meeting notes

If you keep meeting notes as Markdown files, point Daybar at the folder:

```sh
defaults write com.gauthamv.daybar NotesFolder ~/notes/meetings
```

An expanded event then gets a **Prep** button for the note written before the meeting, and
once the meeting has started a **Notes** button for the one written after it. A note in an
Obsidian vault opens in Obsidian; any other opens in your Markdown app.

A note belongs to a day when its file name starts with the date (`2026-12-21-maya-prep.md`) or
its front matter has `date: 2026-12-21`. It is a prep note when the front matter says
`type: prep` or the name ends in `prep`, and a meeting note otherwise. On a day with several
notes, the one that shares the most with the event wins: a time in its first heading, words of
its file name in the event's title, names on a `with:` line among the title and attendees. An
event that matches nothing gets no button.

The `with:` lines also give names to attendees the calendar only knows by address:
`mkhan@example.com` is shown as `Maya Khan` once a note says `with: Maya Khan`.

## Keys

| Key | |
|---|---|
| `←` `→` | previous / next day |
| `↑` `↓` | previous / next week, or move between events once the list has focus |
| `⇥` | focus the event list |
| `space` `⏎` | expand the focused event; `⏎` on a day opens it in Google Calendar |
| `t` | today |
| `esc` | close the menu, the expanded event, list focus, then the popover |

`‹` `›` page the month without moving the selection. **Week** in the footer swaps the list to the
Sunday to Saturday week around the selection, and **Today** jumps back.

## Where the events come from

EventKit, on your machine, cached 60 days back and 90 days ahead and refetched every 5 minutes
and whenever the popover opens. Nothing leaves the machine and there is no telemetry. Calendar
access is granted per code signature, so `make install` signs with the Developer ID identity on
the machine when there is one; an ad hoc build re-prompts on every rebuild. Grant or revoke
access in **System Settings › Privacy & Security › Calendars**.

## License

MIT.
