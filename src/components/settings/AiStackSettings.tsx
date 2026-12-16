import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AiStackConfig } from "@/lib/api/aistack";
import { useAiStackConfig, useSaveAiStackConfig } from "@/lib/query/aistack";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import {
  SettingsBlock,
  SettingsCard,
  SettingsRow,
} from "@/components/settings/SettingsLayout";

const EMPTY: AiStackConfig = { issuer: "", clientId: "", rechargeUrl: "" };

/** 设置 › 通用：AI-Stack 登录用的服务地址、client_id 和充值页。 */
export function AiStackSettings() {
  const { t } = useTranslation();
  const { data } = useAiStackConfig();
  const save = useSaveAiStackConfig();
  const [draft, setDraft] = useState<AiStackConfig>(EMPTY);

  useEffect(() => {
    if (data) setDraft(data);
  }, [data]);

  const dirty =
    !!data &&
    (draft.issuer !== data.issuer ||
      draft.clientId !== data.clientId ||
      draft.rechargeUrl !== data.rechargeUrl);
  const update = (patch: Partial<AiStackConfig>) =>
    setDraft((current) => ({ ...current, ...patch }));

  return (
    <SettingsBlock
      title={t("aistack.settings.title")}
      help={{
        title: t("aistack.settings.title"),
        body: t("aistack.settings.redirectHint"),
      }}
      actions={
        <Button
          variant="outline"
          size="compact"
          disabled={!dirty || save.isPending}
          onClick={() =>
            save.mutate({
              issuer: draft.issuer.trim(),
              clientId: draft.clientId.trim(),
              rechargeUrl: draft.rechargeUrl.trim(),
            })
          }
        >
          {t("aistack.settings.save")}
        </Button>
      }
    >
      <SettingsCard>
        <SettingsRow
          label={t("aistack.settings.issuer")}
          description={t("aistack.settings.description")}
          htmlFor="aistack-issuer"
          control={
            <Input
              id="aistack-issuer"
              className="h-8 w-[260px]"
              value={draft.issuer}
              spellCheck={false}
              placeholder="https://"
              onChange={(event) => update({ issuer: event.target.value })}
            />
          }
        />
        <SettingsRow
          label={t("aistack.settings.clientId")}
          htmlFor="aistack-client-id"
          control={
            <Input
              id="aistack-client-id"
              className="h-8 w-[260px]"
              value={draft.clientId}
              spellCheck={false}
              onChange={(event) => update({ clientId: event.target.value })}
            />
          }
        />
        <SettingsRow
          label={t("aistack.settings.rechargeUrl")}
          description={t("aistack.settings.rechargeUrlHint")}
          htmlFor="aistack-recharge-url"
          control={
            <Input
              id="aistack-recharge-url"
              className="h-8 w-[260px]"
              value={draft.rechargeUrl}
              spellCheck={false}
              placeholder="https://"
              onChange={(event) => update({ rechargeUrl: event.target.value })}
            />
          }
        />
      </SettingsCard>
    </SettingsBlock>
  );
}
