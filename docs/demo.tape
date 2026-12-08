# Record with:  vhs docs/demo.tape   (from the repo root, gpg-vault-tui on PATH)
# The animation is seeded (--seed), so re-recording gives the same frames.

Output docs/demo.gif

Require gpg
Require gpg-vault-tui

Set Shell bash
Set FontFamily "HackGen Console"
Set FontSize 18
Set Width 1120
Set Height 640
Set Padding 16
Set TypingSpeed 60ms
Set Theme "Catppuccin Mocha"

Hide
Type "source scripts/demo-env.sh && PS1='$ ' && clear"
Enter
Sleep 2s
Show

Type "gpg-vault-tui --seed 7 --speed 0.6"
Sleep 300ms
Enter
Sleep 1.2s

# --- encrypt (signed) ---------------------------------------------------------
Type "今日19時に例の場所で。"
Enter
Type "meet at 7pm - bring the drive."
Sleep 700ms
Escape
Sleep 500ms
# vim: change the last word ("drive" -> "USB"), then Space s = sign
Type@150ms "bcw"
Sleep 300ms
Type "USB"
Sleep 300ms
Escape
Sleep 600ms
Space
Sleep 500ms
Type "s"
Sleep 600ms
Enter
Sleep 900ms
# recipient picker: filter + confirm
Type@120ms "ali"
Sleep 600ms
Enter
Sleep 4.5s

# --- round trip: OUTPUT → INPUT, then decrypt ---------------------------------
Space
Sleep 400ms
Type "o"
Sleep 1.5s
Enter
Sleep 5s

Type ":q"
Sleep 400ms
Enter
Sleep 500ms
