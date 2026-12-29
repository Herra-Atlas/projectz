import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FileSpreadsheet, FileText, FileType } from "lucide-react";
import type { MessageAttachment } from "../../features/chat/types";

const previewCache = new Map<string, string>();

async function loadPreview(id: string): Promise<string | null> {
  const cached = previewCache.get(id);
  if (cached) return cached;
  try {
    const attachment = await invoke<{ name: string; mime_type: string; data_base64: string }>(
      "read_message_attachment",
      { id },
    );
    const url = `data:${attachment.mime_type};base64,${attachment.data_base64}`;
    previewCache.set(id, url);
    return url;
  } catch {
    return null;
  }
}

type MessageAttachmentsProps = {
  attachments: MessageAttachment[];
};

export default function MessageAttachments({ attachments }: MessageAttachmentsProps) {
  return (
    <ul className="flex flex-wrap items-start gap-1.5">
      {attachments.map((attachment, index) => (
        <li key={attachment.id ?? `${attachment.name}-${index}`} className="min-w-0">
          {attachment.mime_type.startsWith("image/") ? (
            <AttachmentImage attachment={attachment} />
          ) : (
            <AttachmentChip attachment={attachment} />
          )}
        </li>
      ))}
    </ul>
  );
}

function AttachmentImage({ attachment }: { attachment: MessageAttachment }) {
  const inline = attachment.data_base64
    ? `data:${attachment.mime_type};base64,${attachment.data_base64}`
    : null;
  const [loaded, setLoaded] = useState<string | null>(null);
  const src = inline ?? loaded;

  useEffect(() => {
    if (inline || !attachment.id) return;
    let active = true;
    void loadPreview(attachment.id).then((url) => {
      if (active && url) setLoaded(url);
    });
    return () => {
      active = false;
    };
  }, [inline, attachment.id]);

  if (!src) {
    return (
      <span className="inline-flex max-w-56 items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--rail)] px-2 py-1 text-xs text-[var(--muted)]">
        <FileText size={12} aria-hidden />
        <span className="truncate">{attachment.name}</span>
      </span>
    );
  }

  return (
    <img
      src={src}
      alt={attachment.name}
      title={attachment.name}
      className="max-h-64 max-w-full rounded-lg border border-[var(--line)] object-contain sm:max-w-xs"
    />
  );
}

function AttachmentChip({ attachment }: { attachment: MessageAttachment }) {
  const extension = attachment.name.slice(attachment.name.lastIndexOf(".") + 1).toLowerCase();
  const Icon =
    extension === "xlsx" || extension === "csv"
      ? FileSpreadsheet
      : extension === "pdf"
        ? FileType
        : FileText;
  return (
    <span className="inline-flex max-w-56 items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--rail)] px-2 py-1 text-xs text-[var(--muted)]">
      <Icon size={13} className="shrink-0" aria-hidden />
      <span className="truncate">{attachment.name}</span>
    </span>
  );
}
