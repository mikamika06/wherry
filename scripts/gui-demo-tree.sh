#!/usr/bin/env bash
set -euo pipefail
ROOT="${1:?usage: gui-demo-tree.sh DIR}"
rm -rf "$ROOT/local" "$ROOT/remote" "$ROOT/config"
mkdir -p "$ROOT/config"
mk() {
  local path="$1" size="$2" stamp="$3"
  mkdir -p "$(dirname "$path")"
  head -c "$size" /dev/zero > "$path"
  touch -t "$stamp" "$path"
}
L="$ROOT/local"
mk "$L/Documents/report-q4.pdf" 482133 202612180930
mk "$L/Documents/notes.txt" 2210 202612211415
mk "$L/Documents/budget-2026.xlsx" 73412 202612100800
mk "$L/Documents/contract signed.docx" 129003 202611291120
mk "$L/Documents/Archive/old-notes.txt" 1203 202501050900
for i in $(seq -w 1 14); do n=$((10#$i)); mk "$L/Photos/IMG_20261$((n % 2))0${i}.jpg" $((1800000 + n * 37111)) 20261201$((10 + n % 10))00; done
mk "$L/Projects/site/index.html" 6410 202612201010
mk "$L/Projects/site/css/style.css" 12044 202612201011
mk "$L/Projects/site/js/app.js" 30551 202612201012
mk "$L/Projects/site/images/logo.png" 18220 202612150900
mk "$L/Projects/site/images/hero.jpg" 912345 202612150901
mk "$L/Projects/tools/deploy.sh" 1532 202612190700
mk "$L/Music/track01.mp3" 5123456 202604011200
mk "$L/Music/track02.mp3" 4987001 202604011201
mk "$L/archive-2026.tar.gz" 25165824 202612010600
mk "$L/readme.md" 3120 202612220845
mk "$L/todo.txt" 410 202612221010
mkdir -p "$L/Downloads" "$L/Desktop"
touch -t 202612221000 "$L/Downloads" "$L/Desktop"
R="$ROOT/remote"
mk "$R/public_html/index.html" 6410 202612011010
mk "$R/public_html/about.html" 4210 202612011011
mk "$R/public_html/css/style.css" 11980 202612011012
mk "$R/public_html/js/app.js" 29980 202612011013
mk "$R/public_html/images/logo.png" 18220 202611150900
for i in 1 2 3 4 5 6; do mk "$R/backups/db-2026-12-0${i}.sql.gz" $((8000000 + i * 123457)) 2026120${i}0300; done
mk "$R/logs/access.log" 9876543 202612221005
mk "$R/logs/error.log" 45678 202612221006
mk "$R/logs/2026-11/access.log.1" 12345678 202611300000
mk "$R/.htaccess" 512 202610010900
mk "$R/robots.txt" 68 202610010900
mk "$R/deploy.sh" 1532 202612190700
chmod 755 "$R/deploy.sh" "$L/Projects/tools/deploy.sh"
chmod 600 "$R/.htaccess"
mkdir -p "$R/uploads"
echo "$ROOT"
