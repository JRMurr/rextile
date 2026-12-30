# What a pane runs, by name, for the fuzzer. The last ones stay until Ctrl+C.
stay() {
  trap 'printf "\033[?1000l\033[?1002l\033[?1006l\033[?1049l\033[?25h"; exit 0' INT
  "$@"
}

case $1 in
  clear) printf '\033[H\033[2J\033[3J' ;;
  lines) for n in $(seq 150); do printf '\033[3%dmline %d\033[0m of some text (in brackets) here\n' $((n % 8)) "$n"; done ;;
  long) for n in 1 2 3; do printf 'word%d ' $(seq 120); echo; done ;;
  wide) printf '日本語のテキスト 한국어 中文\n👩‍👩‍👧 🇫🇷 👍🏽 ❤️ é ñ ẹ̀ क्षि\n→ ← ≠ => != === ffi\n' ;;
  styles)
    for n in 1 2 3 4 5 7 8 9 53; do printf '\033[%dmstyle %d\033[0m ' "$n" "$n"; done
    for n in 1 2 3 4 5; do printf '\033[4:%dm\033[58;5;%dmunder\033[0m ' "$n" "$((n + 8))"; done
    for n in $(seq 16 51); do printf '\033[48;5;%dm \033[38;2;%d;80;120m#\033[0m' "$n" "$((n * 4))"; done
    echo ;;
  blocks) printf '▀▁▂▃▄▅▆▇█▉▊▋▌▍▎▏▐░▒▓▔▕▖▗▘▙▚▛▜▝▞▟\n┌─┬─┐ ╔═╦═╗ ╭───╮\n│ │ │ ║ ║ ║ │   │\n└─┴─┘ ╚═╩═╝ ╰───╯\n⣿⡇⢸ 🬀🬁🬂 \n' ;;
  links) printf 'see https://rex.example/docs now\n\033]8;;https://rex.example/hidden\033\\words\033]8;;\033\\ that link\n' ;;
  bell) printf '\a' ;;
  title) printf '\033]2;a title of its own\033\\' ;;
  # Parts of the screen that scroll, lines put in and taken out, and text over text.
  edits) printf '\033[2J\033[3;10r\033[3Hone\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\033[5H\033[2L\033[8H\033[M\033[4;3H\033[3Pab\033[2@c\033[r\033[12H\033[7mover\033[0m\033[12;2H\033[K日本\033[12;4Hx\n' ;;
  # A square, as the Kitty protocol has it.
  picture) printf '\033_Ga=T,f=24,s=2,v=2,c=8,r=4;/wAAAP8AAAD/////\033\\\n\n\n\n\n' ;;

  cat) stay cat ;;
  mouse) printf '\033[?1002h\033[?1006h'; stay cat -v ;;
  full) printf '\033[?1049h\033[H\033[44mA program that fills the screen\033[0m\n\033[?25l'; stay sleep 100000 ;;
  busy) stay sh -c 'n=0; while :; do n=$((n + 1)); echo "busy $n"; sleep 0.05; done' ;;
esac
