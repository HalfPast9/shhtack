# shhtack-run's short view of a long output; see "Long command output" in README.md.
BEGIN { HEAD = 30; TAIL = 100; BEFORE = 2; AFTER = 6; WARNS = 20 }

function flush_cut() {
  if (cut) print "[shhtack-run] ... " cut " lines cut ..."
  cut = 0
}

function show_or_cut(i) {
  if (i in keep) {
    flush_cut()
    print line[i]
  } else {
    if (!cuts) print "[shhtack-run] long output: showing errors, warnings and the last " TAIL " lines; full output: " LOG_PATH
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
  if (n - TAIL > HEAD) show_or_cut(n - TAIL)
  fflush()
}

END {
  flush_cut()
  for (i = (n - TAIL > HEAD ? n - TAIL + 1 : HEAD + 1); i <= n; i++) print line[i]
  if (cuts) print "[shhtack-run] showed " n - cuts " of " n " lines; full output: " LOG_PATH " (SHHTACK_FULL_OUTPUT=1 shows all of it)"
}
