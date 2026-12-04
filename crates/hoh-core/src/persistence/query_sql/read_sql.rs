//! ADR-044 D2: the closed registers of the statements getRun's chain may run.
//! G2 pins this file as a template: only the variants, the `ALL` arrays and the match arms vary.
use super::StmtId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum ReadSql {
    /// H: getRun's watermark, the first read of its transaction (commands::max_seq).
    H,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum RouteSql {
    Watermark,
    UiRunSpec,
    ServingGeneration,
    UiProjectBaselineAtH,
    UiEventPayloadAtH,
    UiRunBaselineUnsettledAtH,
    UiRunLastActivityAtH,
    TaskWinnerAtH,
    TaskStateAtH,
    ImmutableTaskMeta,
    TaskWorkOf,
    TaskRework,
}

impl ReadSql {
    pub(in crate::persistence) const ALL: [ReadSql; 1] = [ReadSql::H];

    pub(in crate::persistence) const fn sql(self) -> &'static str {
        match self {
            ReadSql::H => "SELECT coalesce(max(seq), 0) FROM events",
        }
    }
}

impl RouteSql {
    pub(in crate::persistence) const ALL: [RouteSql; 12] = [
        RouteSql::Watermark,
        RouteSql::UiRunSpec,
        RouteSql::ServingGeneration,
        RouteSql::UiProjectBaselineAtH,
        RouteSql::UiEventPayloadAtH,
        RouteSql::UiRunBaselineUnsettledAtH,
        RouteSql::UiRunLastActivityAtH,
        RouteSql::TaskWinnerAtH,
        RouteSql::TaskStateAtH,
        RouteSql::ImmutableTaskMeta,
        RouteSql::TaskWorkOf,
        RouteSql::TaskRework,
    ];

    pub(in crate::persistence) const fn id(self) -> StmtId {
        match self {
            RouteSql::Watermark => StmtId::Watermark,
            RouteSql::UiRunSpec => StmtId::UiRunSpec,
            RouteSql::ServingGeneration => StmtId::ServingGeneration,
            RouteSql::UiProjectBaselineAtH => StmtId::UiProjectBaselineAtH,
            RouteSql::UiEventPayloadAtH => StmtId::UiEventPayloadAtH,
            RouteSql::UiRunBaselineUnsettledAtH => StmtId::UiRunBaselineUnsettledAtH,
            RouteSql::UiRunLastActivityAtH => StmtId::UiRunLastActivityAtH,
            RouteSql::TaskWinnerAtH => StmtId::TaskWinnerAtH,
            RouteSql::TaskStateAtH => StmtId::TaskStateAtH,
            RouteSql::ImmutableTaskMeta => StmtId::ImmutableTaskMeta,
            RouteSql::TaskWorkOf => StmtId::TaskWorkOf,
            RouteSql::TaskRework => StmtId::TaskRework,
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < ReadSql::ALL.len() {
        assert!(
            ReadSql::ALL[i] as usize == i,
            "ReadSql::ALL is not the declaration order"
        );
        i += 1;
    }
    let mut j = 0;
    while j < RouteSql::ALL.len() {
        assert!(
            RouteSql::ALL[j] as usize == j,
            "RouteSql::ALL is not the declaration order"
        );
        j += 1;
    }
};
