#pragma once

#include "state.h"

namespace sj {

class MainWindow : public std::enable_shared_from_this<MainWindow> {
public:
    static std::shared_ptr<MainWindow> Create(HINSTANCE hInstance);
    ~MainWindow();

    void Show();

    MainWindow(MainWindow const&) = delete;
    MainWindow& operator=(MainWindow const&) = delete;

private:
    explicit MainWindow(HINSTANCE hInstance);
    void Initialize();

    static LRESULT CALLBACK SubclassProc(
        HWND hwnd,
        UINT msg,
        WPARAM wParam,
        LPARAM lParam,
        UINT_PTR uIdSubclass,
        DWORD_PTR dwRefData);

    void SelectPage(int pageIndex);
    void BuildActivePage();
    void UpdateDynamicControls();
    void RefreshExternal();
    void ApplyThemeBrushes();

    winrt::Microsoft::UI::Xaml::UIElement BuildPage0General();
    winrt::Microsoft::UI::Xaml::UIElement BuildPage1Candidates();
    winrt::Microsoft::UI::Xaml::UIElement BuildPage2Appearance();
    winrt::Microsoft::UI::Xaml::UIElement BuildPage3Memory();
    winrt::Microsoft::UI::Xaml::UIElement BuildPage4Diagnostics();
    winrt::Microsoft::UI::Xaml::UIElement BuildPage5About();

    // UI helpers
    winrt::Microsoft::UI::Xaml::Controls::TextBlock MakePageTitle(std::wstring_view text);
    winrt::Microsoft::UI::Xaml::Controls::TextBlock MakeSectionHeader(std::wstring_view text);
    winrt::Microsoft::UI::Xaml::Controls::Border MakeCard(
        winrt::Microsoft::UI::Xaml::UIElement const& content,
        winrt::Microsoft::UI::Xaml::Thickness padding = {16.0, 14.0, 16.0, 14.0});
    winrt::Microsoft::UI::Xaml::Controls::Border MakeSettingCard(
        std::wstring_view title,
        std::wstring_view subtitle,
        winrt::Microsoft::UI::Xaml::UIElement const& rightControl,
        winrt::Microsoft::UI::Xaml::Controls::TextBlock* outSubtitle = nullptr);

    struct ToggleBinding {
        winrt::Microsoft::UI::Xaml::Controls::ToggleSwitch toggle{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::TextBlock stateLabel{nullptr};
    };

    ToggleBinding MakeToggle(
        uint32_t automationId,
        std::wstring_view accessibleName,
        bool isOn,
        std::function<void(bool)> onChanged);
    winrt::Microsoft::UI::Xaml::Controls::Border MakeBoolToggleCard(
        std::wstring_view title,
        std::wstring_view subtitle,
        uint32_t automationId,
        bool& field,
        char const* regValueName,
        ToggleBinding* outBinding = nullptr,
        std::function<void(bool)> onAfterWrite = nullptr);
    winrt::Microsoft::UI::Xaml::Controls::ComboBox MakeCombo(
        uint32_t automationId,
        std::wstring_view accessibleName,
        std::vector<std::wstring_view> const& items,
        int selectedIndex,
        std::function<void(int)> onChanged);
    winrt::Microsoft::UI::Xaml::Controls::CheckBox MakeBitCheckBox(
        uint32_t automationId,
        std::wstring_view label,
        uint32_t& maskField,
        uint8_t bitIndex,
        char const* regValueName,
        std::function<void()> onAfterWrite = nullptr);

    // Page 0 actions
    void RepopulateAppProfiles(std::optional<std::string_view> selectName = std::nullopt);
    void AddAppProfile();
    void ToggleSelectedAppProfile();
    void RemoveSelectedAppProfile();
    void RefreshRunningApps();

    // Async dialogs & background tasks
    winrt::fire_and_forget RunClearLearningFlow();
    winrt::fire_and_forget RunDiagPreviewFlow();
    void StartUpdateCheck();

    HINSTANCE m_hInstance = nullptr;
    HWND m_hwnd = nullptr;
    winrt::Microsoft::UI::Dispatching::DispatcherQueue m_dispatcher{nullptr};
    winrt::Microsoft::UI::Xaml::Window m_window{nullptr};
    winrt::Microsoft::UI::Xaml::Controls::Grid m_rootGrid{nullptr};
    winrt::Microsoft::UI::Xaml::Controls::NavigationView m_navView{nullptr};
    winrt::Microsoft::UI::Xaml::Controls::ScrollViewer m_pageScroller{nullptr};
    std::array<winrt::Microsoft::UI::Xaml::Controls::NavigationViewItem, 6> m_navItems{
        nullptr, nullptr, nullptr, nullptr, nullptr, nullptr};

    AppState m_state;
    int m_activePage = -1;
    bool m_syncing = false;
    bool m_checkingUpdate = false;
    bool m_dialogOpen = false;
    bool m_subclassed = false;

    // Theme-tracked elements for the currently built page
    std::vector<winrt::Microsoft::UI::Xaml::Controls::Border> m_cardPanels;
    std::vector<winrt::Microsoft::UI::Xaml::Controls::Border> m_themedDividers;
    std::vector<winrt::Microsoft::UI::Xaml::Controls::TextBlock> m_themedSubtitles;

    // Live control references for the active page (cleared on page switch)
    struct PageControls {
        void Reset() { *this = PageControls{}; }

        // Page 0
        winrt::Microsoft::UI::Xaml::Controls::ComboBox punctLayoutCombo{nullptr};
        int punctLayoutComboMode = -1;
        winrt::Microsoft::UI::Xaml::Controls::TextBlock punctSubtitle{nullptr};
        ToggleBinding halfPunctToggle{};
        winrt::Microsoft::UI::Xaml::Controls::Button halfPunctResetBtn{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::TextBlock etenNote{nullptr};
        std::vector<std::pair<uint8_t, winrt::Microsoft::UI::Xaml::Controls::CheckBox>> halfPunctChecks;
        winrt::Microsoft::UI::Xaml::Controls::ComboBox appInputCombo{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::ComboBox appModeCombo{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::TextBlock appHint{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::ListView appList{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::Button appToggleBtn{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::Button appRemoveBtn{nullptr};

        // Page 1
        ToggleBinding browserFirstToggle{};
        ToggleBinding abbrevToggle{};
        ToggleBinding englishToggle{};
        ToggleBinding engRevGuardToggle{};
        ToggleBinding engKeyOrderToggle{};
        ToggleBinding engOverwriteToggle{};
        ToggleBinding rerankToggle{};
        winrt::Microsoft::UI::Xaml::Controls::ComboBox rerankLevelCombo{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::CheckBox fuzzyAdjacentCheck{nullptr};

        // Page 3
        winrt::Microsoft::UI::Xaml::Controls::TextBlock memoryStatus{nullptr};

        // Page 4
        ToggleBinding diagLogToggle{};
        winrt::Microsoft::UI::Xaml::Controls::Button diagCopyBtn{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::TextBlock diagFeedback{nullptr};

        // Page 5
        ToggleBinding autoCheckToggle{};
        ToggleBinding notifyToggle{};
        winrt::Microsoft::UI::Xaml::Controls::TextBlock updateStatus{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::Button checkNowBtn{nullptr};
        winrt::Microsoft::UI::Xaml::Controls::Button downloadBtn{nullptr};
    } m_ctrls;
};

} // namespace sj
