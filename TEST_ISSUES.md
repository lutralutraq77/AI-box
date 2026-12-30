# Test issues

Tests that look wrong. Nobody changes them before the user has decided.

## `running_processes` in `src/session.rs` can't fail for its own process

Corrected on 30 December 2026, after the user agreed to the proposal below.

**What happens.** Its last check looks for the name `ai-box` in pieces of 10 letters. That was right for the old name, `claude-box`. A piece of 10 letters is never equal to a name of 6, so the check always expects "not running".

**What it hid.** The program had the same mistake, so it took every running session for one that was cut off, and starting a second session ended the first. The program is repaired, and `a_program_with_our_name_counts_as_running` and the container test `test_1_a_second_session_leaves_the_first_alone` check it.

**Proposal.** Delete the last three lines of `running_processes`, because the new test checks this properly.
