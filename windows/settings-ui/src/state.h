#pragma once

#include "json_lite.h"

namespace sj {

struct AppProfileEntry {
    std::string name;
    uint8_t mode = 0; // 0 = chat, 1 = formal
};

struct HalfPunctItem {
    uint8_t bit = 0;
    std::string label;
    uint8_t group = 0; // 0, 1, 2
};

struct ModelRow {
    std::string code;
    std::string role;
    std::string file;
    std::string sha256_short;
};

struct SettingsData {
    uint8_t key_scheme = 1;
    uint8_t layout = 0;
    uint8_t punct_layout = 0;
    bool half_punct = false;
    uint32_t half_punct_mask = 0x006099FFu;
    uint32_t half_punct_default_mask = 0x006099FFu;
    uint8_t profile_mode = 0;
    std::vector<AppProfileEntry> app_profiles;

    bool prediction = true;
    bool browser_first_syllable = false;
    bool abbreviation = false;
    bool english = true;
    bool english_reversal_guard = true;
    bool english_key_order = true;
    bool english_overwrite = false;
    bool cjk_spacing = false;
    bool demote_sensitive = true;
    bool rerank = true;
    uint8_t rerank_level = 1;

    bool pack_acg = true;
    bool pack_quotes = false;
    bool pack_it = true;
    bool pack_meme = true;
    bool pack_beauty = true;

    uint32_t fuzzy_flags = 0;
    bool tone3_sandhi = true;
    bool candidate_vertical = true;
    bool diag_log = true;
};

struct UpdateState {
    bool auto_check = true;
    bool notify = true;
    std::string status = "never";
    bool has_available_version = false;
    uint32_t avail_major = 0;
    uint32_t avail_minor = 0;
    uint32_t avail_patch = 0;
    std::string status_text;
};

struct HostState {
    bool connected = false;
    uint32_t learning_status_flags = 0;
    std::string memory_status_text;
    uint32_t rerank_levels_mask = 0;
    bool rerank_level_enabled_by_host = false;
    bool diag_empty = true;
};

struct AppState {
    SettingsData settings;
    UpdateState update;
    HostState host;
    std::optional<std::string> acg_date;
    std::vector<ModelRow> models;
    std::vector<std::string> running_apps;
    std::vector<HalfPunctItem> half_punct_items;
};

struct DiagPreviewData {
    bool ok = false;
    bool empty = true;
    uint64_t clear_gen = 0;
    std::string text;
};

struct FfiString {
    char* ptr = nullptr;
    FfiString() = default;
    explicit FfiString(char* p) noexcept : ptr(p) {}
    ~FfiString() {
        if (ptr) {
            sj_settings_free_str(ptr);
        }
    }
    FfiString(FfiString const&) = delete;
    FfiString& operator=(FfiString const&) = delete;
    FfiString(FfiString&& o) noexcept : ptr(o.ptr) { o.ptr = nullptr; }
    FfiString& operator=(FfiString&& o) noexcept {
        if (this != &o) {
            if (ptr) {
                sj_settings_free_str(ptr);
            }
            ptr = o.ptr;
            o.ptr = nullptr;
        }
        return *this;
    }
    std::string_view View() const noexcept {
        return ptr ? std::string_view(ptr) : std::string_view();
    }
};

inline UpdateState ParseUpdateObject(json::Value const& v) {
    UpdateState u;
    if (auto* p = v.Get("auto_check")) u.auto_check = p->AsBool(true);
    if (auto* p = v.Get("notify")) u.notify = p->AsBool(true);
    if (auto* p = v.Get("status")) u.status = p->AsString();
    if (auto* p = v.Get("status_text")) u.status_text = p->AsString();
    if (auto* p = v.Get("available_version"); p && p->IsArray() && p->AsArray().size() >= 3) {
        auto const& arr = p->AsArray();
        u.has_available_version = true;
        u.avail_major = arr[0].AsUInt32();
        u.avail_minor = arr[1].AsUInt32();
        u.avail_patch = arr[2].AsUInt32();
    }
    return u;
}

inline HostState ParseHostObject(json::Value const& v) {
    HostState h;
    if (auto* p = v.Get("connected")) h.connected = p->AsBool(false);
    if (auto* p = v.Get("learning_status_flags")) h.learning_status_flags = p->AsUInt32();
    if (auto* p = v.Get("memory_status_text")) h.memory_status_text = p->AsString();
    if (auto* p = v.Get("rerank_levels_mask")) h.rerank_levels_mask = p->AsUInt32();
    if (auto* p = v.Get("rerank_level_enabled_by_host")) h.rerank_level_enabled_by_host = p->AsBool(false);
    if (auto* p = v.Get("diag_empty")) h.diag_empty = p->AsBool(true);
    return h;
}

inline AppState LoadInitialState() {
    AppState out;
    FfiString raw(sj_settings_load_state_json());
    json::Value root;
    if (!raw.ptr || !json::Parse(raw.View(), root) || !root.IsObject()) {
        return out;
    }

    if (auto* s = root.Get("settings"); s && s->IsObject()) {
        auto& dst = out.settings;
        if (auto* p = s->Get("key_scheme")) dst.key_scheme = static_cast<uint8_t>(std::min<uint32_t>(p->AsUInt32(1), 1));
        if (auto* p = s->Get("layout")) dst.layout = static_cast<uint8_t>(std::min<uint32_t>(p->AsUInt32(0), 1));
        if (auto* p = s->Get("punct_layout")) dst.punct_layout = static_cast<uint8_t>(std::min<uint32_t>(p->AsUInt32(0), 1));
        if (auto* p = s->Get("half_punct")) dst.half_punct = p->AsBool(false);
        if (auto* p = s->Get("half_punct_mask")) dst.half_punct_mask = p->AsUInt32(0x006099FFu);
        if (auto* p = s->Get("half_punct_default_mask")) dst.half_punct_default_mask = p->AsUInt32(0x006099FFu);
        if (auto* p = s->Get("profile_mode")) dst.profile_mode = static_cast<uint8_t>(std::min<uint32_t>(p->AsUInt32(0), 2));
        if (auto* p = s->Get("app_profiles"); p && p->IsArray()) {
            for (auto const& item : p->AsArray()) {
                AppProfileEntry entry;
                if (auto* n = item.Get("name")) entry.name = n->AsString();
                if (auto* m = item.Get("mode")) entry.mode = static_cast<uint8_t>(std::min<uint32_t>(m->AsUInt32(0), 1));
                if (!entry.name.empty()) {
                    dst.app_profiles.push_back(std::move(entry));
                }
            }
        }
        if (auto* p = s->Get("prediction")) dst.prediction = p->AsBool(true);
        if (auto* p = s->Get("browser_first_syllable")) dst.browser_first_syllable = p->AsBool(false);
        if (auto* p = s->Get("abbreviation")) dst.abbreviation = p->AsBool(false);
        if (auto* p = s->Get("english")) dst.english = p->AsBool(true);
        if (auto* p = s->Get("english_reversal_guard")) dst.english_reversal_guard = p->AsBool(true);
        if (auto* p = s->Get("english_key_order")) dst.english_key_order = p->AsBool(true);
        if (auto* p = s->Get("english_overwrite")) dst.english_overwrite = p->AsBool(false);
        if (auto* p = s->Get("cjk_spacing")) dst.cjk_spacing = p->AsBool(false);
        if (auto* p = s->Get("demote_sensitive")) dst.demote_sensitive = p->AsBool(true);
        if (auto* p = s->Get("rerank")) dst.rerank = p->AsBool(true);
        if (auto* p = s->Get("rerank_level")) dst.rerank_level = static_cast<uint8_t>(std::min<uint32_t>(p->AsUInt32(1), 2));
        if (auto* p = s->Get("pack_acg")) dst.pack_acg = p->AsBool(true);
        if (auto* p = s->Get("pack_quotes")) dst.pack_quotes = p->AsBool(false);
        if (auto* p = s->Get("pack_it")) dst.pack_it = p->AsBool(true);
        if (auto* p = s->Get("pack_meme")) dst.pack_meme = p->AsBool(true);
        if (auto* p = s->Get("pack_beauty")) dst.pack_beauty = p->AsBool(true);
        if (auto* p = s->Get("fuzzy_flags")) dst.fuzzy_flags = p->AsUInt32(0);
        if (auto* p = s->Get("tone3_sandhi")) dst.tone3_sandhi = p->AsBool(true);
        if (auto* p = s->Get("candidate_vertical")) dst.candidate_vertical = p->AsBool(true);
        if (auto* p = s->Get("diag_log")) dst.diag_log = p->AsBool(true);
    }

    if (auto* u = root.Get("update"); u && u->IsObject()) {
        out.update = ParseUpdateObject(*u);
    }
    if (auto* h = root.Get("host"); h && h->IsObject()) {
        out.host = ParseHostObject(*h);
    }
    if (auto* d = root.Get("acg_date"); d && d->IsString()) {
        out.acg_date = d->AsString();
    }
    if (auto* ms = root.Get("models"); ms && ms->IsArray()) {
        for (auto const& item : ms->AsArray()) {
            ModelRow m;
            if (auto* p = item.Get("code")) m.code = p->AsString();
            if (auto* p = item.Get("role")) m.role = p->AsString();
            if (auto* p = item.Get("file")) m.file = p->AsString();
            if (auto* p = item.Get("sha256_short")) m.sha256_short = p->AsString();
            out.models.push_back(std::move(m));
        }
    }
    if (auto* ra = root.Get("running_apps"); ra && ra->IsArray()) {
        for (auto const& item : ra->AsArray()) {
            if (item.IsString()) {
                out.running_apps.push_back(item.AsString());
            }
        }
    }
    if (auto* hp = root.Get("half_punct_items"); hp && hp->IsArray()) {
        for (auto const& item : hp->AsArray()) {
            HalfPunctItem hi;
            if (auto* p = item.Get("bit")) hi.bit = static_cast<uint8_t>(p->AsUInt32());
            if (auto* p = item.Get("label")) hi.label = p->AsString();
            if (auto* p = item.Get("group")) hi.group = static_cast<uint8_t>(p->AsUInt32());
            out.half_punct_items.push_back(std::move(hi));
        }
    }
    return out;
}

inline void RefreshExternalInto(AppState& state, bool updateAllowed) {
    FfiString raw(sj_settings_refresh_external_json());
    json::Value root;
    if (!raw.ptr || !json::Parse(raw.View(), root) || !root.IsObject()) {
        return;
    }
    if (auto* h = root.Get("host"); h && h->IsObject()) {
        state.host = ParseHostObject(*h);
    }
    if (updateAllowed) {
        if (auto* u = root.Get("update"); u && u->IsObject()) {
            state.update = ParseUpdateObject(*u);
        }
    }
    if (auto* ra = root.Get("running_apps"); ra && ra->IsArray()) {
        std::vector<std::string> apps;
        apps.reserve(ra->AsArray().size());
        for (auto const& item : ra->AsArray()) {
            if (item.IsString()) {
                apps.push_back(item.AsString());
            }
        }
        state.running_apps = std::move(apps);
    }
}

inline std::vector<std::string> FetchRunningApps() {
    std::vector<std::string> apps;
    FfiString raw(sj_settings_enum_running_apps_json());
    json::Value root;
    if (!raw.ptr || !json::Parse(raw.View(), root) || !root.IsArray()) {
        return apps;
    }
    for (auto const& item : root.AsArray()) {
        if (item.IsString()) {
            apps.push_back(item.AsString());
        }
    }
    return apps;
}

inline DiagPreviewData FetchDiagPreview() {
    DiagPreviewData d;
    FfiString raw(sj_settings_get_diag_preview_json());
    json::Value root;
    if (!raw.ptr || !json::Parse(raw.View(), root) || !root.IsObject()) {
        return d;
    }
    if (auto* p = root.Get("ok")) d.ok = p->AsBool(false);
    if (auto* p = root.Get("empty")) d.empty = p->AsBool(true);
    if (auto* p = root.Get("clear_gen")) d.clear_gen = p->AsUInt64(0);
    if (auto* p = root.Get("text")) d.text = p->AsString();
    return d;
}

inline std::optional<UpdateState> RunBlockingUpdateCheck() {
    FfiString raw(sj_settings_check_update_now_json());
    json::Value root;
    if (!raw.ptr || !json::Parse(raw.View(), root) || !root.IsObject()) {
        return std::nullopt;
    }
    return ParseUpdateObject(root);
}

} // namespace sj
