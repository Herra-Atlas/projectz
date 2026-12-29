import { SettingsPageTitle, SettingRow, SettingsSection } from "../../SettingsSection";
import type { Preferences } from "../../../features/models/usePreferences";
import { NumberInput, type ModelPageProps } from "./shared";

/**
 * How much of a tool's result reaches the model.
 *
 * Four caps rather than one, because the tools differ in what redoing them
 * costs: re-reading a file is cheap, re-running a build is not, and a whole-file
 * read is a deliberate request that should survive the window's normal budget.
 * All four are measured in characters rather than lines: a line count says
 * nothing about size when one line can be a minified 40,000-character script.
 */
export default function ToolLimitsPage({ preferences, onChange }: ModelPageProps) {
  const set = (field: Partial<Preferences>) => onChange({ ...preferences, ...field });
  return (
    <div>
      <SettingsPageTitle>
        <h2 className="text-[17px] font-semibold tracking-tight">Tool limits</h2>
      </SettingsPageTitle>

      <SettingsSection title="Results">
        <SettingRow
          anchor="toolLimits.output"
          label="Tool output"
          description="Characters of any tool's result the model may read. Larger costs more context; smaller makes it re-run a call for the rest."
          control={
            <NumberInput
              value={preferences.toolOutputChars}
              min={1_000}
              max={10_000_000}
              step={1_000}
              label="Tool output in characters"
              onChange={(toolOutputChars) => set({ toolOutputChars })}
            />
          }
        />
        <SettingRow
          anchor="toolLimits.terminal"
          label="Terminal output"
          description="Characters of a command's combined output. Build logs and test runs are the largest results a reply usually produces."
          control={
            <NumberInput
              value={preferences.terminalChars}
              min={1_000}
              max={10_000_000}
              step={1_000}
              label="Terminal output in characters"
              onChange={(terminalChars) => set({ terminalChars })}
            />
          }
        />
      </SettingsSection>

      <SettingsSection title="File reads">
        <SettingRow
          anchor="toolLimits.readFile"
          label="Read window"
          description="Characters in one window of a file. A file longer than this is paged with offset, and the result names where to continue."
          control={
            <NumberInput
              value={preferences.readFileChars}
              min={1_000}
              max={10_000_000}
              step={1_000}
              label="File read window in characters"
              onChange={(readFileChars) =>
                set({
                  readFileChars,
                  // A whole read is never smaller than one window; raising the
                  // window would otherwise make the two settings contradict.
                  readFileFullChars: Math.max(preferences.readFileFullChars, readFileChars),
                })
              }
            />
          }
        />
        <SettingRow
          anchor="toolLimits.readFileFull"
          label="Whole-file read"
          description="Characters a deliberate full read may return. Kept above the window so `full: true` is worth asking for."
          control={
            <NumberInput
              value={preferences.readFileFullChars}
              min={1_000}
              max={10_000_000}
              step={1_000}
              label="Whole-file read in characters"
              onChange={(readFileFullChars) =>
                set({
                  readFileFullChars,
                  readFileChars: Math.min(preferences.readFileChars, readFileFullChars),
                })
              }
            />
          }
        />
      </SettingsSection>
    </div>
  );
}
