import { useEffect, useRef, useState, type MutableRefObject } from "react";
import {
  SETTINGS_NUMBER_BOUNDS,
  commitSettingsNumber,
  type SettingsNumberKey,
} from "./settingsNumber";

type Props = {
  field: SettingsNumberKey;
  value: number;
  draftsRef: MutableRefObject<Partial<Record<SettingsNumberKey, string>>>;
  /** Bumped on save so a field that is still focused shows the committed number. */
  epoch: number;
  onCommit: (field: SettingsNumberKey, value: number) => void;
  onDraftChange?: () => void;
};

/**
 * The visible text is whatever the user has typed, including an empty field.
 * Min, max, and the fallback are applied on blur (and by the parent on save).
 */
export function SettingsNumberInput({
  field,
  value,
  draftsRef,
  epoch,
  onCommit,
  onDraftChange,
}: Props) {
  const bound = SETTINGS_NUMBER_BOUNDS[field];
  const [draft, setDraft] = useState<string | null>(null);
  const [seenEpoch, setSeenEpoch] = useState(epoch);
  const onCommitRef = useRef(onCommit);
  onCommitRef.current = onCommit;

  if (seenEpoch !== epoch) {
    setSeenEpoch(epoch);
    setDraft(null);
  }

  const shown = seenEpoch === epoch && draft !== null ? draft : String(value);

  useEffect(() => {
    return () => {
      const raw = draftsRef.current[field];
      if (typeof raw !== "string") return;
      onCommitRef.current(field, commitSettingsNumber(raw, SETTINGS_NUMBER_BOUNDS[field]));
    };
  }, [draftsRef, field]);

  function remember(raw: string) {
    draftsRef.current[field] = raw;
    setSeenEpoch(epoch);
    setDraft(raw);
    onDraftChange?.();
  }

  return (
    <input
      type="number"
      inputMode="numeric"
      autoComplete="off"
      spellCheck={false}
      min={bound.min}
      max={bound.max}
      step={bound.step ?? 1}
      data-settings-number={field}
      value={shown}
      onFocus={() => remember(shown)}
      onChange={(e) => remember(e.target.value)}
      onBlur={() => {
        const raw = draftsRef.current[field] ?? shown;
        setDraft(null);
        onCommit(field, commitSettingsNumber(raw, bound));
      }}
    />
  );
}
