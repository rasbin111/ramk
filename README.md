# ramk

A minimal GUI editor in Rust with Vim keys, LSP completion, multiple cursors,
syntax highlighting, a file explorer, a file finder, zoom, custom fonts and JSON settings.

## Install

### 1. Rust (1.91 or newer)

Linux and macOS:

    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
    rustup update

Windows: run `rustup-init.exe` from https://rustup.rs and accept the Visual
Studio C++ build tools.

### 2. System packages

    # Ubuntu / Debian
    sudo apt install build-essential libxkbcommon-x11-0 libwayland-dev libgl1 libxcursor1 libxrandr2 libxi6
    # Fedora
    sudo dnf install gcc libxkbcommon-x11 wayland-devel mesa-libGL libXcursor libXrandr libXi
    # Arch
    sudo pacman -S base-devel libxkbcommon-x11 wayland mesa libxcursor libxrandr libxi
    # macOS
    xcode-select --install

### 3. Build and install

    unzip ramk.zip
    cd ramk
    cargo install --path . --locked
    ramk src/main.rs

The program goes to `~/.cargo/bin`. Remove it with `cargo uninstall ramk`.

### Starting it without a terminal

Linux: run `./install-linux.sh` instead of the `cargo install` line. It does
the same and adds ramk to your application menu, with an icon, and to the
"Open With" list for text files.

Windows: after `cargo install`, make a shortcut to
`%USERPROFILE%\.cargo\bin\ramk.exe`. No console window opens.

macOS: make a small app in Automator that runs `~/.cargo/bin/ramk`.

(The Windows and macOS steps are untested.)

Started with no file, ramk shows a short guide. You can also drop files or a
folder onto the window.

### 4. Language servers (only the ones you need)

| Language   | Command |
|------------|---------|
| Rust       | `rustup component add rust-analyzer` |
| C / C++    | `sudo apt install clangd` |
| Python     | `pipx install python-lsp-server` |
| Go         | `go install golang.org/x/tools/gopls@latest` |
| TypeScript | `npm install -g typescript-language-server typescript` |
| Zig        | download `zls` matching your Zig version |

## Keys

| Group | Keys |
|---|---|
| Modes | `i a I A o O` insert, `v` visual, `V` line visual, `Esc` or `Ctrl+[` normal |
| Motions | `h j k l w b e 0 ^ $ % gg G f F t T`, with counts |
| Operators | `d c y` + motion, `dd cc yy`, `D C x s r` |
| Text objects | `iw aw i" a" i' i( a( i{ a{ i[ a[` |
| Paste, undo | `p P`, `u`, `Ctrl+r` |
| Search | `/text`, `n`, `N`, `*` |
| Scrolling | `Ctrl+d Ctrl+u Ctrl+f Ctrl+b` |

### Commands

`:w` `:w name` `:wa` `:q` `:q!` `:wq` `:x` `:e path` `:bn` `:bp` `:bd`
`:bd!` `:42` (go to line) `:s/old/new/g` `:%s/old/new/g` (plain text)

`:Ex` explorer, `:explorer ~/project` change its folder,
`:font /path/to/font.ttf` or `:font default`

`:set rnu` / `:set nornu` turn relative line numbers on or off. To keep them
off, set `relative_numbers = false`. The tab size is `tab_width` (default 4).

### Folding

Blocks fold by indentation. `zc` closes the block the cursor is in, `zo`
opens it, `za` toggles, `zR` opens all, `zM` closes all. Clicking next to a
line number also toggles. `j` and `k` step over closed folds, and `dd` on a
closed fold deletes all of it. Searching or jumping into a fold opens it.
Folds are forgotten after undo.

### Brackets

The bracket next to the cursor and the one it pairs with are highlighted; an
unmatched one turns red. `%` jumps to the pair. Colour: `theme.bracket`.

### Word completion

Even without a language server, typing two letters suggests words from all
open files. Language server results come first when there is one.
`Enter`, `Tab` or `Ctrl+y` picks the highlighted one; `Up`/`Down` or
`Ctrl+n` / `Ctrl+p` move in the list, and `Esc` closes it. If you would rather
`Enter` always means a new line, set `"enter_accepts_completion": false`
(`Tab` still picks). Turn the suggestions off with `"word_completion": false`.

The keys are yours to change with `completion_keys`, which maps a key to
`"next"`, `"previous"`, `"accept"` or `"none"`. To make `Tab` move down the list
and `Shift+Tab` up, with `Enter` still picking:

    { "completion_keys": { "Tab": "next", "S-Tab": "previous" } }

Keys are written like `Tab`, `S-Tab` (Shift), `C-n` (Ctrl), `M-j` (Alt), `Down`,
`Enter`. Keys you do not list keep their defaults. When the list is closed, `Tab`
still types spaces.

### Problems from the language server

When a language server is set up for the file type, its errors and warnings
show in the editor: a wavy underline, a coloured dot beside the line number,
`E2 W1` counts in the status line, and the message for the current line when
the status line has nothing else to say. Colours: `theme.error`, `theme.warning`,
`theme.info`, `theme.hint`. Turn it off with `"diagnostics": false`.

| Keys | Action |
|---|---|
| `Space d` | details of the problems on this line: full message, source, code, related places. `y` copies the text, `Esc` closes |
| `]d` / `[d` | next / previous problem |
| `]e` / `[e` | next / previous error only |
| `Space D` | list every problem in the file; type to filter, `Enter` jumps |

The server updates its problems a moment after you type, so underlines can lag
behind an edit. (`:diagnostic`, `:diagnostics`, `:next-diagnostic` and
`:prev-diagnostic` do the same.)

### Format on save

Saving (`:w`, `:wq`, `:wa`, `Ctrl+s`) runs the formatter for the file type, if
installed: `rustfmt`, `clang-format`, `black`, `gofmt`, `zig fmt` and
`prettier` out of the box. If it fails the file is still saved unformatted and
the message line says why. `:format` formats without saving. Turn it off with
`"format_on_save": false`, or add your own under `"format"`.

### Finding a file

`Space f f`, `Ctrl+p` or `:find` opens a finder for every file in the project
(the folder you opened). Type a few letters of the name or path, in order:
`mn` finds `src/main.rs`. `Up`/`Down` or `Ctrl+n`/`Ctrl+p` choose, `Enter`
opens. With nothing typed it lists recent files first. Hidden folders,
`target` and `node_modules` are skipped, and it stops at 20,000 files.

### File explorer

The explorer is drawn in the editor's own font and size (including a font set
with `font_file`), and zooming scales it with everything else.

`Space e` shows the explorer, or hides it if it is showing. When it appears it
jumps to the current file and sends your keys to it ("keys active"); `q`,
`Esc` or `Tab` gives them back to the editor without hiding it, and `Space E`
(or a click) takes them again. Inside the explorer `Space e` hides it. You can
also click to open or fold.

| Key | Action |
|---|---|
| `j` `k` or arrows | move |
| `l`, `o`, `Enter` | open a file, or open a folder |
| `h` | close the folder, or go to the parent |
| `gg` `G` | first / last |
| `a` | new file (end the name with `/` for a folder; `src/x.rs` makes `src` too) |
| `A` | new folder |
| `r` or `F2` | rename |
| `d` or `Delete` | delete, then `y` to confirm (it is not recoverable) |
| `c` `x` `p` | copy, cut, paste into the selected folder |
| `y` / `Y` | copy the path / the full path |
| `C` / `u` | make the selected folder the root / go up one level |
| `H` | show or hide hidden files |
| `R` | refresh |

New items go in the selected folder, or beside the selected file. Renaming or
moving a file updates its open tab.

The same actions work from the editor:

| Keys or command | Action |
|---|---|
| `Space f n`, `:newfile` | new file next to the current one |
| `Space f N`, `:newfolder` | new folder next to the current file |
| `Space f r`, `:rename` | rename the current file |
| `:newfile path/name.rs` | create it under the project folder and open it |
| `:newfolder path/dir`, `:mkdir path/dir` | create folders |

### Opening files and folders

| How | What |
|---|---|
| `Space o`, `Ctrl+Shift+o`, `:open` | file browser: click, or type to filter and press Enter |
| `Space O`, `:folder` | pick a folder: it becomes the project, shows in the explorer, and new terminals start there |
| `Space r`, `:recent` | recent files and folders (`:clear-recent` empties the list) |
| `:open path`, `:e path`, `:folder path` | by path |
| Drag onto the window | open a file or folder |
| `ramk path/to/folder` | start in a folder |

Typing a name that does not exist opens a new file by that name. `:saveas`
uses the same browser. The window title shows the current file. ramk has no
menus: everything is a key or a `:` command.

### Go to definition

`gd` jumps to the definition of the symbol under the cursor, opening another
tab if needed. `Ctrl+o` (or `Ctrl+t`) goes back, one jump at a time. It needs a
language server and a saved file. Some servers, `clangd` among them, may go to
a declaration until the project is indexed.

### Tabs

Each open file has a tab. Click a tab to switch, `×` or middle-click to close,
`+` for an empty one.

| Keys or command | Action |
|---|---|
| `gt` / `gT`, `Ctrl+PageDown` / `Ctrl+PageUp` | next / previous tab |
| `:tabnew`, `:tabnew path` | new tab |
| `:tabclose` (`!` to discard changes) | close the tab |

`:q` quits the whole editor, not only the current tab.

### Multiple cursors

`Ctrl+n` selects the word, press again for each next match, then `c`, `d`
or `y`. `Ctrl+Down` / `Ctrl+Up` or Ctrl+click add cursors. `Esc` in normal
mode goes back to one cursor.

`Ctrl+Shift+n` puts a cursor on every match at once. In visual mode, `I` and
`A` add a cursor at the start or end of every selected line.

### Completion (insert mode)

The list opens as you type, or with `Ctrl+Space`. `Ctrl+n`/`Ctrl+p` or
arrows move, `Tab`, `Enter` or `Ctrl+y` accept. `Esc` leaves insert mode.

### Extras

| Keys | Action |
|---|---|
| `Space e` or `Ctrl+Shift+e` | show or hide the file explorer (`Space E` moves your keys into it) |
| `Space w` or `Ctrl+s` | save |
| `Ctrl +` / `Ctrl -` / `Ctrl 0` | zoom in / out / reset the whole window: text, explorer, tabs, status line, terminal and pop-ups (also Ctrl+wheel) |
| `H` / `L` | start / end of line |

### Deleting

| Keys | Action |
|---|---|
| `x`, `X` | delete the character under / before the cursor (`3x` takes three) |
| `dw` `db` `d$` `dd` `D` | delete a word, back a word, to the end of the line, the line, the rest of the line |
| Normal mode `Backspace` | move left, also over the start of a line |

In insert mode:

| Keys | Action |
|---|---|
| `Backspace` or `Ctrl+h` | delete one character; in the indentation it goes back one level (the width of `Tab`) |
| `Ctrl+w` or `Option+Backspace` | delete the word before the cursor |
| `Ctrl+u` or `Cmd+Backspace` | delete everything before the cursor on the line |
| `Delete` / `Option+Delete` | delete the character / the word after the cursor |
| `Up` / `Down` | move lines, keeping your column across short lines |

An indented empty line made by `o` or `Enter` goes back to empty when you leave
insert mode, so no stray spaces are left under the cursor. On macOS the Command
key is written `D-` in settings (`"D-s": "w"` is Cmd+S; Cmd+Z, Cmd+plus/minus/0
are set up too).

### Copy, cut and paste

| Keys | In the editor |
|---|---|
| `Ctrl+C` / `Ctrl+X` | copy / cut the selection, or the whole line |
| `Ctrl+V` | paste from the system clipboard |
| `y` `d` `p` | Vim yank, delete and put |

Drag with the mouse, or use `v` / `V`, to select. On macOS use Cmd.

### Terminal

`Ctrl+`` `, `Space t` or `:term` opens it. `Ctrl+`` ` hides it again, and the
shell keeps running. Click the editor or the terminal to move between them.

| Keys | In the terminal |
|---|---|
| `Ctrl+C` | interrupt, as usual |
| drag, then `Ctrl+Shift+C` | copy (on macOS, Cmd+C) |
| `Ctrl+Shift+V` | paste (on macOS, Cmd+V) |
| mouse wheel | scroll back |

Set `shell = "/usr/bin/fish"` in the config to use another shell.

## Settings

Settings are JSON files. Saved changes apply within a second.

| File | Applies to |
|---|---|
| `~/.config/ramk/settings.json` | everything you edit (macOS: `~/Library/Application Support/ramk/`, Windows: `%APPDATA%\ramk\`) |
| `.ramk/settings.json` in the folder you start ramk in | that project only, and wins over yours |

`:settings` and `:settings-project` open them as tabs (and create them if
needed). A file with a mistake is skipped and the message line says why.

    {
      "font_size": 18,
      "tab_width": 2,
      "relative_numbers": false,
      "font_file": "~/.fonts/MyMono.ttf",
      "syntax_theme": "base16-ocean.dark",
      "format_on_save": true,
      "theme": { "background": "#101418" },
      "normal": { " q": ":q" },
      "keys": { "C-s": "none" },
      "lsp": { "lua": { "command": "lua-language-server", "language": "lua" } },
      "format": { "lua": { "command": "stylua", "args": ["-"] } }
    }

You only write what you want to change. Every setting and its default is
listed in `config.default.toml`.

## Code layout

| File | Contents |
|---|---|
| `src/editor.rs` | window, drawing, language server handling |
| `src/editor/vim.rs` | modes, motions, operators, commands |
| `src/buffer.rs` | text, cursors, undo |
| `src/features.rs` | zoom, fonts, highlighting |
| `src/explorer.rs` | file explorer |
| `src/terminal.rs` | built-in terminal |
| `src/picker.rs` | file browser window |
| `src/recent.rs` | recent files and folders |
| `src/format.rs` | format on save |
| `src/lsp.rs` | LSP client |
| `src/config.rs` | settings loading (JSON over built-in defaults) |

## Themes

ramk starts with the Nord colours. To change the whole look, add one line to
your settings (`Space ,`):

    { "preset": "gruber-darker" }

Presets: `nord` and `gruber-darker` (the Emacs theme Tsoding uses: dark grey
background, yellow keywords, green strings, brown comments, grey-green types and
numbers, blue-grey function names). Anything else you write in your settings
overrides the preset, for example `{ "preset": "gruber-darker", "theme": { "cursor": "#ff5555" } }`.
You can also define your own preset under `"presets"`.

**Window colours** are the `theme` setting: `background`, `foreground`,
`cursor`, `selection`, `dim` (line numbers), `bracket`, `error`, `warning`,
`info`, `hint`. They also colour the explorer, tabs, pop-ups and terminal.

**Code colours** come from `syntax_theme`, one of: `Nord`, `Dracula`,
`gruvbox-dark`, `gruvbox-light`, `zenburn`, `TwoDark`, `OneHalfDark`,
`OneHalfLight`, `Solarized (dark)`, `Solarized (light)`, `Monokai Extended`,
`Sublime Snazzy`, `Visual Studio Dark+`, `Coldark-Dark`, `Coldark-Cold`,
`GitHub`, `InspiredGitHub`, `DarkNeon`, `base16-ocean.dark`,
`base16-ocean.light`, `base16-eighties.dark`, `base16-mocha.dark`, `1337`.
`"plain"` draws all code in the foreground colour.

**Your own code colours** go in `syntax_colors`, on top of the scheme. The kinds
are `comment string escape number constant keyword modifier type function macro
preprocessor operator punctuation variable field tag attribute invalid`:

    {
      "syntax_theme": "plain",
      "syntax_colors": { "keyword": "#ffdd33", "string": "#73c936", "comment": "#cc8c3c" }
    }

Every colour stays readable. If a colour in a scheme, a preset or your own
settings is too close to the background to read, it is lightened (or darkened on
a light background) until it can be, so line numbers, comments and errors never
disappear. Number literals such as `0b111`, `0x1F` and `1.5e3` are coloured as
a whole even where the language's syntax file only colours part of them.

## Large files

Files over 8 MB, and files with very long lines (minified code, one-line JSON),
open in large file mode: no syntax colours, word suggestions, bracket matching
or language server, which are the things that get slow. Editing, searching,
folding and scrolling still work, and a line a megabyte long is drawn as
quickly as a short one. Only the part of a long line that is on screen is
drawn, so very long lines scroll sideways with `h`, `l` and `$`.

Colours in normal files are worked out a few milliseconds at a time, so jumping
far into a big file never freezes the window (colours near the jump may be a
little off until you scroll). Changes reach the language server a few times a
second rather than on every key.

| Setting | Default | Meaning |
|---|---|---|
| `large_file_mb` | `8` | size where large file mode starts |
| `max_file_mb` | `1024` | files bigger than this are not opened |

Loading is done before the window answers, so a file of several hundred
megabytes takes a moment to appear. To see where time goes, start ramk with
the environment variable `RAMK_TRACE=1`: slow frames and load times are
printed to the terminal.

## Limits

This is a subset of Vim. There is no `.` repeat, macros, named registers,
marks, `W B E`, regex search, split windows or diagnostics. Search is case
sensitive. Use a monospace font. Very large files will feel slow.

Tested on Linux (X11) with `clangd`. macOS, Windows, Wayland and other
language servers are untested. macOS normally reserves Ctrl+Up/Down, so
rebind those there.
