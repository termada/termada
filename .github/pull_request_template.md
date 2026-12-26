<!--
Fix one problem. The PR title becomes the commit on main, so write it as
`type(scope): what now happens`, in plain language, such as
"fix(sidebar): a folded heading stays folded after a restart".
-->

## Problem

<!-- What goes wrong, or what is missing, in a sentence or two: what you saw,
what you expected, and the steps or setup that show it. -->

## Change

<!-- How this fixes it. If it spans the daemon, the window and the agents,
say why each part is needed for the same fix. -->

## Scope

<!-- The issue it closes (Closes #123), or why a small, obvious fix needs
none. What it leaves out, and anything it changes for other machines or
older versions. -->

## Verification

<!-- What you ran and what it showed: the fix's test failing on main and passing
here, if it has one, what a scratch daemon (`scripts/dev`) showed, and output where
it helps, after the checks in CONTRIBUTING.md. Mention what you
didn't test only when it matters to this change. "Tests pass" is not evidence. Screen changes need before and after captures. -->
