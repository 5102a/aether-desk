import { AETHER_I18N_RESOURCES } from "@aetherdesk/core";
import i18n from "i18next";
import { initReactI18next } from "react-i18next";

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: AETHER_I18N_RESOURCES,
    lng: "zh-CN",
    fallbackLng: "zh-CN",
    interpolation: {
      escapeValue: false,
    },
  });
}

export { i18n };
