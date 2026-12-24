import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import { Field, TextInput } from "@/components/ui/Field";
import { Notice } from "@/components/ui/Notice";
import { unwrap } from "@/lib/api";
import { commands, type ServerEntryView } from "@/lib/bindings";
import { logError, reportError, userMessage } from "@/lib/report";

export type ServerEditTarget = { mode: "add" } | { mode: "edit"; server: ServerEntryView };

/**
 * 实例级多人服务器新增 / 编辑弹窗（懒加载）：
 * 仅用于非关联可写实例，保存成功后直接回传后端返回的最新服务器列表。
 */
export function ServerEditDialog({
  instanceId,
  readonly,
  target,
  onClose,
  onSaved,
}: {
  instanceId: string;
  readonly: boolean;
  target: ServerEditTarget | null;
  onClose: () => void;
  onSaved: (servers: ServerEntryView[], mode: "add" | "edit", displayName: string) => void;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [address, setAddress] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const isEdit = target?.mode === "edit";
  const initialName = target?.mode === "edit" ? target.server.name : "";
  const initialAddress = target?.mode === "edit" ? target.server.address : "";

  useEffect(() => {
    if (!target) return;
    setName(initialName);
    setAddress(initialAddress);
    setError(null);
    setSaving(false);
  }, [target, initialName, initialAddress]);

  const submit = async () => {
    if (!target || saving || readonly) return;
    const trimmedName = name.trim();
    const trimmedAddress = address.trim();

    if (!trimmedName) {
      setError(t("detail.servers.errorEmptyName"));
      return;
    }
    if (!trimmedAddress || /\s/.test(trimmedAddress) || trimmedAddress.includes("..")) {
      setError(t("detail.servers.errorBadAddress"));
      return;
    }

    setSaving(true);
    setError(null);
    try {
      const next =
        target.mode === "add"
          ? unwrap(await commands.instancesServersAdd(instanceId, trimmedName, trimmedAddress))
          : unwrap(
              await commands.instancesServersUpdate(
                instanceId,
                target.server.address,
                trimmedName,
                trimmedAddress,
              ),
            );
      onSaved(next, target.mode, trimmedName);
      onClose();
    } catch (err) {
      logError(err, target.mode === "add" ? "新增多人服务器" : "编辑多人服务器");
      setError(userMessage(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog
      open={target !== null}
      onClose={() => {
        if (!saving) onClose();
      }}
      title={t(isEdit ? "detail.servers.editTitle" : "detail.servers.addTitle")}
      footer={
        <>
          <Button variant="ghost" disabled={saving} onClick={onClose}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" disabled={saving || readonly} onClick={() => void submit()}>
            {t(isEdit ? "detail.servers.saveBtn" : "detail.servers.addBtn")}
          </Button>
        </>
      }
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        {error && (
          <Notice tone="danger" role="alert">
            {error}
          </Notice>
        )}
        <Field label={t("detail.servers.nameLabel")}>
          <TextInput
            value={name}
            data-autofocus
            disabled={saving}
            maxLength={120}
            placeholder={t("detail.servers.namePlaceholder")}
            onChange={(event) => {
              setName(event.target.value);
              if (error) setError(null);
            }}
          />
        </Field>
        <Field label={t("detail.servers.addressLabel")} hint={t("detail.servers.addressHint")}>
          <TextInput
            value={address}
            disabled={saving}
            maxLength={255}
            className="font-mono"
            placeholder={t("detail.servers.addressPlaceholder")}
            onChange={(event) => {
              setAddress(event.target.value);
              if (error) setError(null);
            }}
          />
        </Field>
        <button type="submit" className="sr-only" tabIndex={-1} aria-hidden>
          {t(isEdit ? "detail.servers.saveBtn" : "detail.servers.addBtn")}
        </button>
      </form>
    </Dialog>
  );
}

/**
 * 删除多人服务器二次确认弹窗（同包懒加载）：防止误点直接移除服务器记录。
 */
export function ServerRemoveDialog({
  instanceId,
  readonly,
  server,
  onClose,
  onRemoved,
}: {
  instanceId: string;
  readonly: boolean;
  server: ServerEntryView | null;
  onClose: () => void;
  onRemoved: (servers: ServerEntryView[]) => void;
}) {
  const { t } = useTranslation();
  const [removing, setRemoving] = useState(false);

  const confirm = async () => {
    if (!server || removing || readonly) return;
    setRemoving(true);
    try {
      const next = unwrap(await commands.instancesServersRemove(instanceId, server.address));
      onRemoved(next);
      toast.success(t("detail.servers.removedToast", { name: server.name || server.address }));
      onClose();
    } catch (err) {
      reportError(err, "删除多人服务器");
    } finally {
      setRemoving(false);
    }
  };

  return (
    <Dialog
      open={server !== null}
      onClose={() => {
        if (!removing) onClose();
      }}
      title={t("detail.servers.removeConfirmTitle")}
      footer={
        <>
          <Button variant="secondary" disabled={removing} onClick={onClose}>
            {t("common.cancel")}
          </Button>
          <Button variant="danger" disabled={removing || readonly} onClick={() => void confirm()}>
            {t("detail.servers.removeConfirmBtn")}
          </Button>
        </>
      }
    >
      <p className="text-fg-muted text-sm leading-relaxed">
        {t("detail.servers.removeConfirmHint", {
          name: server?.name || server?.address || "",
          address: server?.address ?? "",
        })}
      </p>
    </Dialog>
  );
}
