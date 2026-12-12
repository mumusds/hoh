//! Direct-PTY names for the keyboard set. Bodies live in `keyboard` so the matrix runs the same
//! functions on every path. An empty delivery table is identity, which is the direct path.

use super::keyboard::{self, transport};
use super::pty::R;

fn direct() {
    transport::clear_active();
}

#[test]
fn s1_keyboard_multiline_and_paste() -> R {
    direct();
    keyboard::s1_keyboard_multiline_and_paste()
}

#[test]
fn s1_keyboard_shift_enter_no_action() -> R {
    direct();
    keyboard::s1_keyboard_shift_enter_no_action()
}

#[test]
fn s1_keyboard_escape_timing_all_scopes() -> R {
    direct();
    keyboard::s1_keyboard_escape_timing_all_scopes()
}

#[test]
fn fast_pair_retries_late_cr_on_fresh_client() -> R {
    direct();
    keyboard::fast_pair_retries_late_cr_on_fresh_client()
}

#[test]
fn s1_keyboard_escape_closes_one_layer_and_list_enter_only_opens() -> R {
    direct();
    keyboard::s1_keyboard_escape_closes_one_layer_and_list_enter_only_opens()
}

#[test]
fn s1_keyboard_history_confirmation() -> R {
    direct();
    keyboard::s1_keyboard_history_confirmation()
}

#[test]
fn s1_keyboard_noops_and_history_preview_stay_disarmed() -> R {
    direct();
    keyboard::s1_keyboard_noops_and_history_preview_stay_disarmed()
}

#[test]
fn s1_keyboard_confirmed_edits_rearm() -> R {
    direct();
    keyboard::s1_keyboard_confirmed_edits_rearm()
}

#[test]
fn fix1_palette_ctrl_p_cancel_then_enter_sends_nothing() -> R {
    direct();
    keyboard::fix1_palette_ctrl_p_cancel_then_enter_sends_nothing()
}

#[test]
fn fix1_detach_ctrl_c_cancel_then_enter_sends_nothing() -> R {
    direct();
    keyboard::fix1_detach_ctrl_c_cancel_then_enter_sends_nothing()
}

#[test]
fn s1_keyboard_ctrl_c_clear_and_choices() -> R {
    direct();
    keyboard::s1_keyboard_ctrl_c_clear_and_choices()
}

#[test]
fn s1_keyboard_list_enter_with_armed_draft() -> R {
    direct();
    keyboard::s1_keyboard_list_enter_with_armed_draft()
}

#[test]
fn s1_keyboard_rejected_paste_does_not_arm() -> R {
    direct();
    keyboard::s1_keyboard_rejected_paste_does_not_arm()
}

#[test]
fn s1_keyboard_rejected_history_does_not_accept_an_earlier_preview() -> R {
    direct();
    keyboard::s1_keyboard_rejected_history_does_not_accept_an_earlier_preview()
}

#[test]
fn s1_keyboard_bounded_paste_discards_tail_then_resumes_keys() -> R {
    direct();
    keyboard::s1_keyboard_bounded_paste_discards_tail_then_resumes_keys()
}

// The PTY paste clauses of AC-015-03 not covered above (M4-T07 S5a): direct path only, no
// TEST-015-03 name until the whole AC is proven.

#[test]
fn s5_paste_final_body_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused() -> R {
    direct();
    keyboard::paste::s5_paste_final_body_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused()
}

#[test]
fn s5_paste_split_at_utf8_crlf_and_marker_boundaries() -> R {
    direct();
    keyboard::paste::s5_paste_split_at_utf8_crlf_and_marker_boundaries()
}

#[test]
fn s5_unfinished_paste_then_signal_exits_without_sending() -> R {
    direct();
    keyboard::paste::s5_unfinished_paste_then_signal_exits_without_sending()
}

#[test]
fn s5_unfinished_64_mib_paste_holds_at_most_the_limit() -> R {
    direct();
    keyboard::paste::s5_unfinished_64_mib_paste_holds_at_most_the_limit()
}

#[test]
fn s5_legal_paste_ctrl_c_and_slash_are_data() -> R {
    direct();
    keyboard::paste::s5_legal_paste_ctrl_c_and_slash_are_data()
}

// The raw SGR clauses (S3a): direct application-PTY tests under their S3a names in this binary.

#[test]
fn s3_sgr_coordinate_300_then_the_next_key_is_not_swallowed() -> R {
    direct();
    keyboard::sgr::s3_sgr_coordinate_300_then_the_next_key_is_not_swallowed()
}

#[test]
fn s3_truncated_sgr_hands_the_key_back_and_x10_is_skipped_whole() -> R {
    direct();
    keyboard::sgr::s3_truncated_sgr_hands_the_key_back_and_x10_is_skipped_whole()
}

#[test]
fn s3_malformed_sgr_is_bounded_in_bytes_and_time() -> R {
    direct();
    keyboard::sgr::s3_malformed_sgr_is_bounded_in_bytes_and_time()
}

#[test]
fn s3_fix1_a_report_split_right_after_esc_bracket_forms_no_event_after_its_deadline() -> R {
    direct();
    keyboard::sgr::s3_fix1_a_report_split_right_after_esc_bracket_forms_no_event_after_its_deadline(
    )
}

#[test]
fn s3_fix1_a_sigwinch_stream_never_keeps_an_unfinished_sequence_open() -> R {
    direct();
    keyboard::sgr::s3_fix1_a_sigwinch_stream_never_keeps_an_unfinished_sequence_open()
}

#[test]
fn s3c_click_selects_a_timeline_row_and_a_double_click_opens_its_detail() -> R {
    direct();
    keyboard::click::s3c_click_selects_a_timeline_row_and_a_double_click_opens_its_detail()
}
