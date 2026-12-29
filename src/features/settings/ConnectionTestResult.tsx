export type ConnectionTest = {
  /** The input values that were tested. */
  key: string;
  phase: "testing" | "ok" | "error";
  message: string;
};

const PHASE_LABELS: Record<ConnectionTest["phase"], string> = {
  testing: "テスト中",
  ok: "成功",
  error: "失敗",
};

export function ConnectionTestResult({ test, label }: { test: ConnectionTest; label: string }) {
  return (
    <p
      className={`connection-test-result is-${test.phase}`}
      role={test.phase === "error" ? "alert" : "status"}
      aria-label={label}
    >
      <span className="connection-test-label">{PHASE_LABELS[test.phase]}</span>
      <span>{test.message}</span>
    </p>
  );
}
