# shhtack-run's short view of a command's output, read line by line from stdin: the first HEAD lines
# as they come, each error line and the first WARNS warning lines with BEFORE lines before and AFTER
# after, then the last TAIL lines. Output of HEAD + TAIL lines or fewer passes unchanged. A line
# leaves the TAIL window, shown or cut, as soon as TAIL newer lines have arrived, so the view streams.
# LOG is the file holding every line.
BEGIN { HEAD = 30; TAIL = 100; BEFORE = 2; AFTER = 6; WARNS = 20 }

function flush_cut() {
  if (cut) print "[shhtack-run] ... " cut " lines cut ..."
  cut = 0
}

function leave(i) {
  if (i in keep) {
    flush_cut()
    print line[i]
  } else {
    if (!cuts) print "[shhtack-run] long output: showing errors, warnings and the last " TAIL " lines; full output: " LOG
    cut++; cuts++
  }
  delete line[i]; delete keep[i]
}

{
  n++
  if (n <= HEAD) { print; fflush(); next }
  line[n] = $0
  hit = /error(\[|:)|^error|FAIL|panicked at|test result:|^E   |ERR!|Error:|Traceback|^failures:|fatal:|Killed/
  if (!hit && /warning:|WARN/ && warns < WARNS) { hit = 1; warns++ }
  if (hit) {
    for (j = n - BEFORE; j <= n; j++) if (j in line) keep[j] = 1
    keep_to = n + AFTER
  }
  if (n <= keep_to) keep[n] = 1
  if (n - TAIL > HEAD) leave(n - TAIL)
  fflush()
}

END {
  flush_cut()
  for (i = (n - TAIL > HEAD ? n - TAIL + 1 : HEAD + 1); i <= n; i++) print line[i]
  if (cuts) print "[shhtack-run] showed " n - cuts " of " n " lines; full output: " LOG " (SHHTACK_FULL_OUTPUT=1 shows all of it)"
}
