import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { File, Folder } from "lucide-react";

import { formatBytes } from "../../../features/downloads/format";
import type { StrataFile } from "../../../features/strata/types";

/**
 * What is inside one model folder.
 *
 * Read-only on purpose: these are Strata's files, including the ones it prepares
 * itself, and a delete button here would be a delete button on an engine's own
 * work. The parent owns the disclosure; this only renders what it was opened for.
 */
export function StrataModelTree({ modelId }: { modelId: string }) {
  /** `null` while reading, so an empty folder and a pending read look different. */
  const [files, setFiles] = useState<StrataFile[] | null>(null);

  useEffect(() => {
    setFiles(null);
    if (!modelId) {
      setFiles([]);
      return;
    }
    let live = true;
    void invoke<StrataFile[]>("strata_model_files", { modelId })
      .then((items) => {
        if (live) setFiles(items);
      })
      .catch(() => {
        if (live) setFiles([]);
      });
    return () => {
      live = false;
    };
  }, [modelId]);

  if (files === null) {
    return <p className="py-1 text-[11px] text-[var(--quiet)]">Reading files…</p>;
  }
  if (files.length === 0) {
    return <p className="py-1 text-[11px] text-[var(--quiet)]">No files to show.</p>;
  }

  return (
    <div className="divide-y divide-[var(--line)]">
      {files.slice(0, 60).map((file) => (
        <div key={file.path} className="flex min-h-8 items-center gap-2 py-1 text-xs text-[var(--muted)]">
          {file.is_dir ? (
            <Folder size={12} className="shrink-0 text-[var(--quiet)]" />
          ) : (
            <File size={12} className="shrink-0 text-[var(--quiet)]" />
          )}
          <span className="min-w-0 flex-1 truncate" title={file.path}>
            {file.name}
          </span>
          {!file.is_dir && <span className="shrink-0 text-[11px] text-[var(--quiet)]">{formatBytes(file.size_bytes)}</span>}
        </div>
      ))}
      {files.length > 60 && (
        <p className="py-1 text-[11px] text-[var(--quiet)]">…and {files.length - 60} more</p>
      )}
    </div>
  );
}
