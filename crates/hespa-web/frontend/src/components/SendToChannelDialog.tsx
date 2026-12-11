import { useEffect, useMemo, useState } from "react";
import { Send } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import { channelLabel } from "@/lib/channels";
import { useHespa } from "@/lib/store";

/**
 * "Send to channel" (message action, `/send` without a target, command menu): sends text to
 * a connected chat now. Without a chat id it goes to the channel's Inbox chats.
 */
export function SendToChannelDialog() {
  const { sendToChannelDraft, closeSendToChannel, sendToChannel, channelStatuses, connected, sendFrame } =
    useHespa();
  const open = sendToChannelDraft !== null;
  const live = useMemo(
    () => channelStatuses.filter((s) => s.state === "connected" || s.state === "degraded"),
    [channelStatuses]
  );
  const [channel, setChannel] = useState("");
  const [chat, setChat] = useState("");
  const [text, setText] = useState("");
  const [file, setFile] = useState("");

  useEffect(() => {
    if (!open) return;
    setText(sendToChannelDraft ?? "");
    setChat("");
    setFile("");
    if (connected) sendFrame({ type: "list_channels" }, { silent: true });
  }, [open, sendToChannelDraft, connected, sendFrame]);

  useEffect(() => {
    if (!live.some((s) => s.channel === channel)) setChannel(live[0]?.channel ?? "");
  }, [live, channel]);

  const target = chat.trim() ? `${channel}:${chat.trim()}` : channel;
  const canSend = connected && channel !== "" && (text.trim() !== "" || file.trim() !== "");
  const submit = () => {
    if (canSend && sendToChannel(target, text, file)) closeSendToChannel();
  };

  return (
    <Dialog open={open} onOpenChange={(v) => !v && closeSendToChannel()}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>Send to channel</DialogTitle>
          <DialogDescription>
            {live.length === 0
              ? "No channel bridge is connected."
              : "Without a chat id the message goes to the channel's Inbox chats. An explicit chat must be in the bridge allowlist."}
          </DialogDescription>
        </DialogHeader>
        <div className="grid gap-3">
          <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-2">
            <label className="grid gap-1 text-xs text-muted-foreground">
              Channel
              <NativeSelect
                aria-label="Channel"
                value={channel}
                onChange={(e) => setChannel(e.target.value)}
                disabled={live.length === 0}
              >
                {live.map((s) => (
                  <option key={s.channel} value={s.channel}>
                    {channelLabel(s.channel)}
                  </option>
                ))}
              </NativeSelect>
            </label>
            <label className="grid gap-1 text-xs text-muted-foreground">
              Chat (optional)
              <Input
                aria-label="Chat id"
                placeholder="Inbox chats"
                value={chat}
                onChange={(e) => setChat(e.target.value)}
                className="font-mono"
              />
            </label>
          </div>
          <Textarea
            aria-label="Message"
            value={text}
            onChange={(e) => setText(e.target.value)}
            rows={8}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                submit();
              }
            }}
          />
          <label className="grid gap-1 text-xs text-muted-foreground">
            File (optional)
            <Input
              aria-label="File path"
              placeholder="Absolute path on the daemon host"
              value={file}
              onChange={(e) => setFile(e.target.value)}
              className="font-mono"
            />
          </label>
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={closeSendToChannel}>
            Cancel
          </Button>
          <Button onClick={submit} disabled={!canSend}>
            <Send className="h-3.5 w-3.5" />
            Send to {target || "channel"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
