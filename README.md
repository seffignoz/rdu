# <img src="assets/rdu.png" width="48" height="48" align="absmiddle" alt=""> rdu

A terminal disk usage explorer for macOS and Linux, written in Rust and inspired by [gdu](https://github.com/dundee/gdu). Browse a directory by size, jump to the biggest files anywhere under it, or see which large files and folders were created most recently.

![rdu browsing macOS system fonts, with files ranked by disk usage](assets/rdu-macos-fonts.png)

## Quick start

With Rust installed, run these commands from the project directory.

```sh
cargo install --locked --path .
rdu ~/Downloads
```

To find newly created folders using at least 1 GiB on disk, run this command.

```sh
rdu --view recent-folders --min-size 1GiB .
```

## In the browser

| Key | View |
| --- | --- |
| `1` | Browse the current directory by size |
| `2` | Biggest files across the scan |
| `3` | Newest big files by creation time |
| `4` | Newest big folders by their own creation time |

The newest views start at **100 MiB** and include entries with a known creation time. Folder sizes include their contents. Press `m` to change the minimum without rescanning.

Use `↑` and `↓` to select an entry. `Enter` opens a folder or locates a ranked file in its parent directory. Press `D` to review the selected file’s path, then `y` to move it to the system Trash or `Esc` to cancel. The view updates after the move. Press `?` for all controls or `q` to quit.

## License

[MIT](LICENSE)
