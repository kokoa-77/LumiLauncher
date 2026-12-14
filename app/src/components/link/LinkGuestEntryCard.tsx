import { CheckCircle2, ClipboardPaste, LogIn, Settings2 } from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { CommandError, unwrap } from "@/lib/api";
import { commands, type LinkCodeParseResult, type LinkSnapshot } from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";
import { useAccountStore, useCurrentAccount } from "@/stores/accounts";
import { useAppStore } from "@/stores/app";
import { showLaunchAuthIssue } from "@/stores/game";
import { useLinkStore } from "@/stores/link";
import { Button } from "../ui/Button";
import { Field, TextInput } from "../ui/Field";
import { IconTile } from "../ui/IconTile";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Tag } from "../ui/Tag";

/** 空闲态访客加入房间卡片：实时校验房间码格式与校验和，并支持在认证或连接阶段取消。 */
export function LinkGuestEntryCard({
  snapshot,
  onOpenSettings,
}: {
  snapshot: LinkSnapshot;
  onOpenSettings: () => void;
}) {
  const { t } = useTranslation();
  const currentAccount = useCurrentAccount();
  const setAddOpen = useAccountStore((s) => s.setAddOpen);
  const linkSettings = useAppStore((s) => s.settings?.link ?? null);
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const refreshLink = useLinkStore((s) => s.refresh);
  const setGuestRoomCode = useLinkStore((s) => s.setGuestRoomCode);
  const clearGuestRoomCode = useLinkStore((s) => s.clearGuestRoomCode);

  const [codeInput, setCodeInput] = useState("");
  const [parseState, setParseState] = useState<{ raw: string; result: LinkCodeParseResult } | null>(
    null,
  );
  const [submitting, setSubmitting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const parseSeqRef = useRef(0);

  useEffect(() => {
    const trimmed = codeInput.trim();
    if (!trimmed) {
      parseSeqRef.current += 1;
      setParseState(null);
      return;
    }
    const seq = ++parseSeqRef.current;
    const timer = window.setTimeout(() => {
      void commands
        .linkCodeParse(codeInput)
        .then((result) => {
          if (parseSeqRef.current === seq) {
            setParseState({ raw: codeInput, result });
          }
        })
        .catch((error: unknown) => {
          logError(error, "校验联机房间码");
        });
    }, 80);
    return () => {
      window.clearTimeout(timer);
    };
  }, [codeInput]);

  const modeLabel = linkSettings?.privacyMode
    ? t("link.host.mode.privacy")
    : linkSettings?.directOnly
      ? t("link.host.mode.directOnly")
      : t("link.host.mode.standard");
  const componentReady = snapshot.component?.state === "installed";
  const hasAccount = currentAccount !== null;
  const trimmedCode = codeInput.trim();
  const matchedParse = parseState && parseState.raw === codeInput ? parseState.result : null;
  const hasParseError =
    matchedParse !== null && !matchedParse.valid && matchedParse.errorCode !== "empty";
  const canJoin =
    componentReady && hasAccount && trimmedCode.length > 0 && !hasParseError && !submitting;

  const joinRoom = async (rawCode: string) => {
    if (!componentReady || !hasAccount) return;
    setSubmitting(true);
    try {
      let targetCode = matchedParse?.valid ? (matchedParse.normalized ?? rawCode) : rawCode;
      if (!matchedParse || parseState?.raw !== rawCode) {
        const checked = await commands.linkCodeParse(rawCode);
        setParseState({ raw: rawCode, result: checked });
        if (!checked.valid) return;
        targetCode = checked.normalized ?? rawCode;
      } else if (!matchedParse.valid) {
        return;
      }

      setGuestRoomCode(targetCode);
      const next = unwrap(await commands.linkJoin(targetCode));
      applySnapshot(next);
      if (next.role === "guest") {
        setCodeInput("");
        setParseState(null);
      } else {
        clearGuestRoomCode();
      }
    } catch (error: unknown) {
      clearGuestRoomCode();
      if (error instanceof CommandError) {
        if (
          error.code.startsWith("auth.") &&
          showLaunchAuthIssue(error, () => void joinRoom(rawCode))
        ) {
          return;
        }
        if (error.code.startsWith("link.")) {
          logError(error, "加入联机房间");
          void refreshLink().catch((refreshErr: unknown) => logError(refreshErr, "刷新联机状态"));
          return;
        }
      }
      reportError(error, "加入联机房间");
    } finally {
      setSubmitting(false);
    }
  };

  const handleCancelJoin = async () => {
    if (cancelling) return;
    setCancelling(true);
    try {
      const next = unwrap(await commands.linkLeave());
      clearGuestRoomCode();
      applySnapshot(next);
    } catch (error: unknown) {
      reportError(error, "取消加入房间");
    } finally {
      setCancelling(false);
    }
  };

  const handlePasteCode = async () => {
    try {
      const clip = (await navigator.clipboard.readText()).trim();
      if (!clip) {
        toast.info(t("link.guest.clipboardEmpty"));
        return;
      }
      setCodeInput(clip);
    } catch (error: unknown) {
      reportError(error, t("link.guest.pasteBtn"));
    }
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    if (!canJoin) return;
    void joinRoom(codeInput);
  };

  return (
    <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <IconTile icon={<LogIn className="size-5" aria-hidden />} size={40} />
          <div className="min-w-0">
            <SectionTitle title={t("link.guest.entryTitle")} />
            <p className="mt-0.5 text-fg-muted text-xs leading-relaxed">
              {t("link.guest.entrySubtitle")}
            </p>
          </div>
        </div>
        <Button variant="ghost" size="sm" onClick={onOpenSettings}>
          <Settings2 className="size-4" aria-hidden />
          {t("link.host.adjustSettings")}
        </Button>
      </div>

      <form onSubmit={handleSubmit} className="flex flex-1 flex-col justify-between gap-4">
        <div className="flex flex-col gap-3">
          <Field label={t("link.guest.codeLabel")} hint={t("link.guest.codeHint")}>
            <div className="flex items-center gap-2">
              <TextInput
                value={codeInput}
                onChange={(event) => setCodeInput(event.target.value)}
                placeholder={t("link.guest.codePlaceholder")}
                autoComplete="off"
                spellCheck={false}
                aria-label={t("link.guest.codeLabel")}
                disabled={submitting}
                className="min-w-0 flex-1 font-mono text-xs uppercase tracking-wider placeholder:normal-case placeholder:tracking-normal placeholder:text-xs lumi-num"
              />
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void handlePasteCode()}
                disabled={submitting}
              >
                <ClipboardPaste className="size-4" aria-hidden />
                {t("link.guest.pasteBtn")}
              </Button>
            </div>
          </Field>

          {matchedParse?.valid && matchedParse.normalized && (
            <p className="flex items-center gap-1.5 text-success text-xs" role="status">
              <CheckCircle2 className="size-4 shrink-0" aria-hidden />
              <span>{t("link.guest.codeValidHint")}</span>
              <code className="font-mono font-medium lumi-num">{matchedParse.normalized}</code>
            </p>
          )}

          {hasParseError && matchedParse?.errorCode && (
            <p className="text-danger text-xs" role="alert">
              {t(`link.guest.codeError.${matchedParse.errorCode}`)}
            </p>
          )}

          {!hasAccount && (
            <Notice
              tone="warning"
              title={t("link.guest.noAccountTitle")}
              action={
                <Button variant="secondary" size="sm" onClick={() => setAddOpen(true)}>
                  {t("link.host.signInBtn")}
                </Button>
              }
            >
              {t("link.guest.noAccountBody")}
            </Notice>
          )}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 border-line border-t pt-3">
          <div className="flex flex-wrap items-center gap-2">
            <Tag tone="neutral">{modeLabel}</Tag>
            {!componentReady && (
              <span className="text-fg-muted text-xs">{t("link.host.installComponentFirst")}</span>
            )}
          </div>

          <div className="flex items-center gap-2">
            {submitting && (
              <Button
                type="button"
                variant="secondary"
                size="md"
                disabled={cancelling}
                onClick={() => void handleCancelJoin()}
              >
                {t("common.cancel")}
              </Button>
            )}
            <Button type="submit" variant="primary" size="md" disabled={!canJoin}>
              {submitting ? (
                <LightSpinner className="size-4" />
              ) : (
                <LogIn className="size-4" aria-hidden />
              )}
              {submitting ? t("link.guest.joiningBtn") : t("link.guest.joinBtn")}
            </Button>
          </div>
        </div>
      </form>
    </section>
  );
}
