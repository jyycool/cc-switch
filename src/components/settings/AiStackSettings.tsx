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

const EMPTY: AiStackConfig = { rechargeUrl: "" };

/** 设置 › 通用：AI-Stack 的充值页地址。平台地址和 client_id 内置在程序里，这里不提供。 */
export function AiStackSettings() {
  const { t } = useTranslation();
  const { data } = useAiStackConfig();
  const save = useSaveAiStackConfig();
  const [draft, setDraft] = useState<AiStackConfig>(EMPTY);

  useEffect(() => {
    if (data) setDraft(data);
  }, [data]);

  const dirty = !!data && draft.rechargeUrl !== data.rechargeUrl;
  const update = (patch: Partial<AiStackConfig>) =>
    setDraft((current) => ({ ...current, ...patch }));

  return (
    <SettingsBlock
      title={t("aistack.settings.title")}
      actions={
        <Button
          variant="outline"
          size="compact"
          disabled={!dirty || save.isPending}
          onClick={() =>
            save.mutate({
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
