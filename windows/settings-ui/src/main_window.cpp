#include "pch.h"
#include "main_window.h"
#include "../resource.h"

namespace sj {

namespace mux = winrt::Microsoft::UI::Xaml;
namespace muxa = winrt::Microsoft::UI::Xaml::Automation;
namespace muxc = winrt::Microsoft::UI::Xaml::Controls;
namespace muxm = winrt::Microsoft::UI::Xaml::Media;
namespace muxmi = winrt::Microsoft::UI::Xaml::Media::Imaging;
namespace muxd = winrt::Microsoft::UI::Dispatching;
namespace muxw = winrt::Microsoft::UI::Windowing;
namespace mut = winrt::Microsoft::UI::Text;

namespace {

constexpr UINT_PTR kMinSizeSubclassId = 1;
constexpr int kDefaultWidthDip = 900;
constexpr int kDefaultHeightDip = 640;
constexpr int kMinWidthDip = 720;
constexpr int kMinHeightDip = 520;

struct SyncGuard {
    bool& flag;
    bool prev;
    explicit SyncGuard(bool& f) noexcept : flag(f), prev(f) { flag = true; }
    ~SyncGuard() noexcept { flag = prev; }
    SyncGuard(SyncGuard const&) = delete;
    SyncGuard& operator=(SyncGuard const&) = delete;
};

muxm::FontFamily FontDisplay() {
    return muxm::FontFamily(L"Segoe UI Variable Display, Microsoft JhengHei UI");
}

muxm::FontFamily FontText() {
    return muxm::FontFamily(L"Segoe UI Variable Text, Microsoft JhengHei UI");
}

muxm::FontFamily FontMono() {
    return muxm::FontFamily(L"Consolas, Microsoft JhengHei UI");
}

muxm::Brush ThemeBrush(wchar_t const* key) {
    auto res = mux::Application::Current().Resources();
    if (auto obj = res.TryLookup(winrt::box_value(key))) {
        return obj.try_as<muxm::Brush>();
    }
    return nullptr;
}

void TryApplyAccentButtonStyle(muxc::Button const& btn) {
    auto res = mux::Application::Current().Resources();
    if (auto obj = res.TryLookup(winrt::box_value(L"AccentButtonStyle"))) {
        if (auto st = obj.try_as<mux::Style>()) {
            btn.Style(st);
        }
    }
}

muxm::ImageSource CreateIconBitmap(HINSTANCE hInst, int sizePx) {
    HICON hIcon = static_cast<HICON>(LoadImageW(
        hInst,
        MAKEINTRESOURCEW(IDI_APPICON),
        IMAGE_ICON,
        sizePx,
        sizePx,
        LR_DEFAULTCOLOR));
    if (!hIcon) {
        return nullptr;
    }

    BITMAPINFO bmi{};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = sizePx;
    bmi.bmiHeader.biHeight = -sizePx; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    HDC hdcScreen = GetDC(nullptr);
    HDC hdcMem = CreateCompatibleDC(hdcScreen);
    void* bits = nullptr;
    HBITMAP hDib = CreateDIBSection(hdcScreen, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0);

    muxmi::WriteableBitmap wb{nullptr};
    if (hdcMem && hDib && bits) {
        const size_t byteCount = static_cast<size_t>(sizePx) * static_cast<size_t>(sizePx) * 4u;
        std::memset(bits, 0, byteCount);
        HGDIOBJ oldBmp = SelectObject(hdcMem, hDib);
        DrawIconEx(hdcMem, 0, 0, hIcon, sizePx, sizePx, 0, nullptr, DI_NORMAL);
        SelectObject(hdcMem, oldBmp);

        wb = muxmi::WriteableBitmap(sizePx, sizePx);
        auto buf = wb.PixelBuffer();
        if (buf && buf.Length() >= byteCount) {
            std::memcpy(buf.data(), bits, byteCount);
            wb.Invalidate();
        }
    }

    if (hDib) DeleteObject(hDib);
    if (hdcMem) DeleteDC(hdcMem);
    if (hdcScreen) ReleaseDC(nullptr, hdcScreen);
    DestroyIcon(hIcon);
    return wb;
}

winrt::hstring FormatUpdateStatusText(UpdateState const& u, bool checking) {
    if (checking) {
        return L"更新狀態：正在檢查更新…";
    }
    if (!u.status_text.empty()) {
        return json::Utf8ToHstring(u.status_text);
    }
    if (u.status == "up_to_date") {
        return L"更新狀態：目前已是最新版本。";
    }
    if (u.status == "available" && u.has_available_version) {
        return winrt::hstring(
            L"更新狀態：有新版本可用（" +
            std::to_wstring(u.avail_major) + L"." +
            std::to_wstring(u.avail_minor) + L"." +
            std::to_wstring(u.avail_patch) + L"）。");
    }
    if (u.status == "error") {
        return L"更新狀態：檢查更新失敗，請稍後再試。";
    }
    return L"更新狀態：尚未檢查更新。";
}

} // namespace

std::shared_ptr<MainWindow> MainWindow::Create(HINSTANCE hInstance) {
    auto self = std::shared_ptr<MainWindow>(new MainWindow(hInstance));
    self->Initialize();
    return self;
}

MainWindow::MainWindow(HINSTANCE hInstance)
    : m_hInstance(hInstance),
      m_dispatcher(muxd::DispatcherQueue::GetForCurrentThread()),
      m_state(LoadInitialState()) {}

MainWindow::~MainWindow() {
    if (m_hwnd && m_subclassed) {
        RemoveWindowSubclass(m_hwnd, &MainWindow::SubclassProc, kMinSizeSubclassId);
        m_subclassed = false;
    }
}

LRESULT CALLBACK MainWindow::SubclassProc(
    HWND hwnd,
    UINT msg,
    WPARAM wParam,
    LPARAM lParam,
    UINT_PTR uIdSubclass,
    DWORD_PTR) {
    if (msg == WM_GETMINMAXINFO) {
        auto* mmi = reinterpret_cast<MINMAXINFO*>(lParam);
        const UINT dpi = GetDpiForWindow(hwnd);
        const int scale = static_cast<int>(dpi ? dpi : 96);
        mmi->ptMinTrackSize.x = MulDiv(kMinWidthDip, scale, 96);
        mmi->ptMinTrackSize.y = MulDiv(kMinHeightDip, scale, 96);
        return 0;
    }
    if (msg == WM_NCDESTROY) {
        RemoveWindowSubclass(hwnd, &MainWindow::SubclassProc, uIdSubclass);
    }
    return DefSubclassProc(hwnd, msg, wParam, lParam);
}

void MainWindow::Initialize() {
    m_window = mux::Window();
    const winrt::hstring title = json::Utf8ToHstring(sj_settings_window_title());
    m_window.Title(title);
    m_window.SystemBackdrop(muxm::MicaBackdrop{});
    m_window.ExtendsContentIntoTitleBar(true);

    if (auto native = m_window.try_as<IWindowNative>()) {
        native->get_WindowHandle(&m_hwnd);
    }

    if (m_hwnd) {
        HICON hBig = static_cast<HICON>(LoadImageW(
            m_hInstance,
            MAKEINTRESOURCEW(IDI_APPICON),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_DEFAULTCOLOR | LR_SHARED));
        HICON hSmall = static_cast<HICON>(LoadImageW(
            m_hInstance,
            MAKEINTRESOURCEW(IDI_APPICON),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR | LR_SHARED));
        if (hBig) {
            SendMessageW(m_hwnd, WM_SETICON, ICON_BIG, reinterpret_cast<LPARAM>(hBig));
        }
        if (hSmall) {
            SendMessageW(m_hwnd, WM_SETICON, ICON_SMALL, reinterpret_cast<LPARAM>(hSmall));
        }

        if (auto appWindow = m_window.AppWindow()) {
            if (hBig || hSmall) {
                try {
                    appWindow.SetIcon(winrt::Microsoft::UI::GetIconIdFromIcon(hBig ? hBig : hSmall));
                } catch (...) {
                }
            }
            const UINT dpi = GetDpiForWindow(m_hwnd);
            const int scale = static_cast<int>(dpi ? dpi : 96);
            appWindow.Resize({MulDiv(kDefaultWidthDip, scale, 96), MulDiv(kDefaultHeightDip, scale, 96)});
        }

        m_subclassed = SetWindowSubclass(m_hwnd, &MainWindow::SubclassProc, kMinSizeSubclassId, 0) != FALSE;
    }

    m_rootGrid = muxc::Grid();
    m_rootGrid.Language(L"zh-TW");
    {
        muxc::RowDefinition titleRow;
        titleRow.Height(mux::GridLength{1.0, mux::GridUnitType::Auto});
        muxc::RowDefinition bodyRow;
        bodyRow.Height(mux::GridLength{1.0, mux::GridUnitType::Star});
        m_rootGrid.RowDefinitions().Append(titleRow);
        m_rootGrid.RowDefinitions().Append(bodyRow);
    }

    // Extended titlebar with 16x16 official icon + window title
    muxc::Grid titleBar;
    titleBar.Height(40.0);
    titleBar.Padding({16.0, 0.0, 16.0, 0.0});
    {
        muxc::ColumnDefinition iconCol;
        iconCol.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
        muxc::ColumnDefinition textCol;
        textCol.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
        titleBar.ColumnDefinitions().Append(iconCol);
        titleBar.ColumnDefinitions().Append(textCol);

        muxc::Image iconImg;
        iconImg.Width(16.0);
        iconImg.Height(16.0);
        iconImg.Margin({0.0, 0.0, 10.0, 0.0});
        iconImg.VerticalAlignment(mux::VerticalAlignment::Center);
        if (auto src = CreateIconBitmap(m_hInstance, 32)) {
            iconImg.Source(src);
        }
        muxc::Grid::SetColumn(iconImg, 0);

        muxc::TextBlock titleTb;
        titleTb.Text(title);
        titleTb.FontFamily(FontText());
        titleTb.FontSize(12.0);
        titleTb.VerticalAlignment(mux::VerticalAlignment::Center);
        muxc::Grid::SetColumn(titleTb, 1);

        titleBar.Children().Append(iconImg);
        titleBar.Children().Append(titleTb);
    }
    muxc::Grid::SetRow(titleBar, 0);
    m_rootGrid.Children().Append(titleBar);

    // NavigationView (220px left pane, 6 items)
    m_navView = muxc::NavigationView();
    muxa::AutomationProperties::SetAutomationId(m_navView, L"100");
    m_navView.Language(L"zh-TW");
    m_navView.OpenPaneLength(220.0);
    m_navView.IsSettingsVisible(false);
    m_navView.IsBackButtonVisible(muxc::NavigationViewBackButtonVisible::Collapsed);
    m_navView.IsPaneToggleButtonVisible(false);
    m_navView.PaneDisplayMode(muxc::NavigationViewPaneDisplayMode::Left);
    m_navView.IsPaneOpen(true);
    m_navView.CompactModeThresholdWidth(0.0);
    m_navView.ExpandedModeThresholdWidth(0.0);

    struct NavSpec {
        wchar_t const* id;
        wchar_t const* label;
        wchar_t const* glyph;
    };
    constexpr std::array<NavSpec, 6> kNavSpecs{{
        {L"nav_0", L"一般", L"\uE713"},
        {L"nav_1", L"選字", L"\uE8C1"},
        {L"nav_2", L"外觀", L"\uE771"},
        {L"nav_3", L"選字記憶", L"\uE81C"},
        {L"nav_4", L"診斷", L"\uE9D9"},
        {L"nav_5", L"關於", L"\uE946"},
    }};

    for (size_t i = 0; i < kNavSpecs.size(); ++i) {
        muxc::NavigationViewItem item;
        muxa::AutomationProperties::SetAutomationId(item, kNavSpecs[i].id);
        muxa::AutomationProperties::SetName(item, kNavSpecs[i].label);
        item.Content(winrt::box_value(kNavSpecs[i].label));
        item.Tag(winrt::box_value(static_cast<int32_t>(i)));
        item.FontFamily(FontText());
        muxc::FontIcon icon;
        icon.Glyph(kNavSpecs[i].glyph);
        item.Icon(icon);
        m_navView.MenuItems().Append(item);
        m_navItems[i] = item;
    }

    m_pageScroller = muxc::ScrollViewer();
    m_pageScroller.VerticalScrollBarVisibility(muxc::ScrollBarVisibility::Auto);
    m_pageScroller.HorizontalScrollBarVisibility(muxc::ScrollBarVisibility::Disabled);
    m_navView.Content(m_pageScroller);

    muxc::Grid::SetRow(m_navView, 1);
    m_rootGrid.Children().Append(m_navView);
    m_window.Content(m_rootGrid);
    m_window.SetTitleBar(titleBar);

    std::weak_ptr<MainWindow> weak = weak_from_this();

    m_navView.SelectionChanged([weak](
        muxc::NavigationView const&,
        muxc::NavigationViewSelectionChangedEventArgs const& args) {
        auto self = weak.lock();
        if (!self || self->m_syncing) {
            return;
        }
        if (auto item = args.SelectedItem().try_as<muxc::NavigationViewItem>()) {
            if (auto tag = item.Tag()) {
                self->SelectPage(winrt::unbox_value<int32_t>(tag));
            }
        }
    });

    m_window.Activated([weak](auto&&, mux::WindowActivatedEventArgs const& args) {
        auto self = weak.lock();
        if (!self) {
            return;
        }
        if (args.WindowActivationState() != mux::WindowActivationState::Deactivated) {
            self->RefreshExternal();
        }
    });

    m_window.Closed([weak](auto&&, auto&&) {
        if (auto self = weak.lock()) {
            self->m_hwnd = nullptr;
            self->m_subclassed = false;
        }
    });

    m_rootGrid.ActualThemeChanged([weak](auto&&, auto&&) {
        if (auto self = weak.lock()) {
            self->ApplyThemeBrushes();
        }
    });

    {
        SyncGuard guard(m_syncing);
        m_navView.SelectedItem(m_navItems[0]);
    }
    SelectPage(0);
}

void MainWindow::Show() {
    m_window.Activate();
}

void MainWindow::ApplyThemeBrushes() {
    auto cardBg = ThemeBrush(L"CardBackgroundFillColorDefaultBrush");
    auto cardStroke = ThemeBrush(L"CardStrokeColorDefaultBrush");
    auto secFg = ThemeBrush(L"TextFillColorSecondaryBrush");
    if (cardBg && cardStroke) {
        for (auto const& card : m_cardPanels) {
            card.Background(cardBg);
            card.BorderBrush(cardStroke);
        }
    }
    if (cardStroke) {
        for (auto const& div : m_themedDividers) {
            div.Background(cardStroke);
        }
        if (m_ctrls.appList) {
            m_ctrls.appList.BorderBrush(cardStroke);
        }
    }
    if (secFg) {
        for (auto const& tb : m_themedSubtitles) {
            tb.Foreground(secFg);
        }
    }
    UpdateDynamicControls();
}

void MainWindow::SelectPage(int pageIndex) {
    if (pageIndex < 0 || pageIndex >= 6) {
        return;
    }
    const bool pageChanged = (m_activePage != pageIndex);
    m_activePage = pageIndex;
    if (pageChanged) {
        BuildActivePage();
    }
    if (pageIndex == 1 || pageIndex == 3 || pageIndex == 4 || pageIndex == 5) {
        RefreshExternal();
    } else {
        UpdateDynamicControls();
    }
}

void MainWindow::BuildActivePage() {
    m_cardPanels.clear();
    m_themedDividers.clear();
    m_themedSubtitles.clear();
    m_ctrls.Reset();

    mux::UIElement page{nullptr};
    switch (m_activePage) {
    case 0: page = BuildPage0General(); break;
    case 1: page = BuildPage1Candidates(); break;
    case 2: page = BuildPage2Appearance(); break;
    case 3: page = BuildPage3Memory(); break;
    case 4: page = BuildPage4Diagnostics(); break;
    case 5: page = BuildPage5About(); break;
    default: break;
    }
    m_pageScroller.Content(page);
    m_pageScroller.ChangeView(nullptr, 0.0, nullptr, true);
}

void MainWindow::RefreshExternal() {
    RefreshExternalInto(m_state, !m_checkingUpdate);
    UpdateDynamicControls();
}

void MainWindow::UpdateDynamicControls() {
    auto const& s = m_state.settings;
    auto const& h = m_state.host;
    auto const& u = m_state.update;

    auto setToggleEnabled = [](ToggleBinding const& tb, bool enabled) {
        if (tb.toggle) {
            tb.toggle.IsEnabled(enabled);
        }
        if (tb.stateLabel) {
            if (auto br = ThemeBrush(enabled ? L"TextFillColorPrimaryBrush" : L"TextFillColorDisabledBrush")) {
                tb.stateLabel.Foreground(br);
            }
        }
    };

    // Page 0
    const bool msScheme = (s.key_scheme == 1);
    if (m_ctrls.punctLayoutCombo) {
        const int wantMode = msScheme ? 1 : 0;
        if (m_ctrls.punctLayoutComboMode != wantMode) {
            SyncGuard guard(m_syncing);
            m_ctrls.punctLayoutCombo.Items().Clear();
            if (msScheme) {
                m_ctrls.punctLayoutCombo.Items().Append(winrt::box_value(L"微軟注音（原廠）"));
                m_ctrls.punctLayoutCombo.SelectedIndex(0);
            } else {
                m_ctrls.punctLayoutCombo.Items().Append(winrt::box_value(L"蘋果"));
                m_ctrls.punctLayoutCombo.Items().Append(winrt::box_value(L"小麥"));
                m_ctrls.punctLayoutCombo.SelectedIndex(std::clamp<int>(s.punct_layout, 0, 1));
            }
            m_ctrls.punctLayoutComboMode = wantMode;
        }
        m_ctrls.punctLayoutCombo.IsEnabled(!msScheme);
    }
    if (m_ctrls.punctSubtitle) {
        if (msScheme) {
            m_ctrls.punctSubtitle.Text(
                L"微軟注音模式一律採用原廠標點；按鍵習慣切回 Mac 可選擇蘋果或小麥");
        } else {
            m_ctrls.punctSubtitle.Text(L"選擇全形標點符號的按鍵組合");
        }
    }
    if (m_ctrls.halfPunctResetBtn) {
        m_ctrls.halfPunctResetBtn.IsEnabled(s.half_punct);
    }
    for (auto const& [bit, cb] : m_ctrls.halfPunctChecks) {
        const bool etenBlocked = (s.layout == 1) && (bit == 22 || bit == 26);
        cb.IsEnabled(s.half_punct && !etenBlocked);
    }
    if (m_ctrls.etenNote) {
        m_ctrls.etenNote.Visibility(s.layout == 1 ? mux::Visibility::Visible : mux::Visibility::Collapsed);
    }
    if (m_ctrls.appToggleBtn) {
        m_ctrls.appToggleBtn.IsEnabled(!s.app_profiles.empty());
    }
    if (m_ctrls.appRemoveBtn) {
        m_ctrls.appRemoveBtn.IsEnabled(!s.app_profiles.empty());
    }

    // Page 1
    setToggleEnabled(m_ctrls.browserFirstToggle, s.prediction);
    setToggleEnabled(m_ctrls.abbrevToggle, s.prediction);

    const bool stdLayout = (s.layout == 0);
    setToggleEnabled(m_ctrls.englishToggle, stdLayout);
    setToggleEnabled(m_ctrls.engKeyOrderToggle, stdLayout && s.english);
    setToggleEnabled(m_ctrls.engRevGuardToggle, stdLayout && s.english && s.english_key_order);
    setToggleEnabled(m_ctrls.engOverwriteToggle, stdLayout && s.english);

    setToggleEnabled(m_ctrls.rerankToggle, s.demote_sensitive);
    if (m_ctrls.rerankLevelCombo) {
        m_ctrls.rerankLevelCombo.IsEnabled(
            s.demote_sensitive && s.rerank && h.rerank_level_enabled_by_host);
    }
    if (m_ctrls.fuzzyAdjacentCheck) {
        m_ctrls.fuzzyAdjacentCheck.IsEnabled(stdLayout);
    }

    // Page 3
    if (m_ctrls.memoryStatus) {
        m_ctrls.memoryStatus.Text(json::Utf8ToHstring(h.memory_status_text));
    }

    // Page 4
    if (m_ctrls.diagCopyBtn) {
        m_ctrls.diagCopyBtn.IsEnabled(s.diag_log && !h.diag_empty);
    }

    // Page 5
    setToggleEnabled(m_ctrls.notifyToggle, u.auto_check);
    if (m_ctrls.checkNowBtn) {
        m_ctrls.checkNowBtn.IsEnabled(!m_checkingUpdate);
    }
    if (m_ctrls.updateStatus) {
        m_ctrls.updateStatus.Text(FormatUpdateStatusText(u, m_checkingUpdate));
    }
    if (m_ctrls.downloadBtn) {
        const bool showDl = !m_checkingUpdate && u.status == "available" && u.has_available_version;
        m_ctrls.downloadBtn.Visibility(showDl ? mux::Visibility::Visible : mux::Visibility::Collapsed);
        if (showDl) {
            m_ctrls.downloadBtn.Content(winrt::box_value(winrt::hstring(
                L"前往下載 " +
                std::to_wstring(u.avail_major) + L"." +
                std::to_wstring(u.avail_minor) + L"." +
                std::to_wstring(u.avail_patch))));
        }
    }
}

muxc::TextBlock MainWindow::MakePageTitle(std::wstring_view text) {
    muxc::TextBlock tb;
    tb.Text(text);
    tb.FontFamily(FontDisplay());
    tb.FontSize(28.0);
    tb.FontWeight(mut::FontWeights::SemiBold());
    tb.Margin({0.0, 0.0, 0.0, 12.0});
    return tb;
}

muxc::TextBlock MainWindow::MakeSectionHeader(std::wstring_view text) {
    muxc::TextBlock tb;
    tb.Text(text);
    tb.FontFamily(FontText());
    tb.FontSize(14.0);
    tb.FontWeight(mut::FontWeights::SemiBold());
    tb.Margin({0.0, 12.0, 0.0, 4.0});
    return tb;
}

muxc::Border MainWindow::MakeCard(mux::UIElement const& content, mux::Thickness padding) {
    muxc::Border card;
    if (auto bg = ThemeBrush(L"CardBackgroundFillColorDefaultBrush")) {
        card.Background(bg);
    }
    if (auto stroke = ThemeBrush(L"CardStrokeColorDefaultBrush")) {
        card.BorderBrush(stroke);
    }
    card.BorderThickness({1.0, 1.0, 1.0, 1.0});
    card.CornerRadius({4.0, 4.0, 4.0, 4.0});
    card.Padding(padding);
    card.Child(content);
    m_cardPanels.push_back(card);
    return card;
}

muxc::Border MainWindow::MakeSettingCard(
    std::wstring_view title,
    std::wstring_view subtitle,
    mux::UIElement const& rightControl,
    muxc::TextBlock* outSubtitle) {
    muxc::Grid grid;
    muxc::ColumnDefinition leftCol;
    leftCol.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
    muxc::ColumnDefinition rightCol;
    rightCol.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
    grid.ColumnDefinitions().Append(leftCol);
    grid.ColumnDefinitions().Append(rightCol);

    muxc::StackPanel textStack;
    textStack.Spacing(2.0);
    textStack.Margin({0.0, 0.0, 16.0, 0.0});
    textStack.VerticalAlignment(mux::VerticalAlignment::Center);

    muxc::TextBlock titleTb;
    titleTb.Text(title);
    titleTb.FontFamily(FontText());
    titleTb.FontSize(14.0);
    titleTb.FontWeight(mut::FontWeights::Normal());
    titleTb.TextWrapping(mux::TextWrapping::Wrap);
    textStack.Children().Append(titleTb);

    if (!subtitle.empty() || outSubtitle != nullptr) {
        muxc::TextBlock subTb;
        subTb.Text(subtitle);
        subTb.FontFamily(FontText());
        subTb.FontSize(12.0);
        subTb.FontWeight(mut::FontWeights::Normal());
        subTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { subTb.Foreground(br); }
        m_themedSubtitles.push_back(subTb);
        textStack.Children().Append(subTb);
        if (outSubtitle) {
            *outSubtitle = subTb;
        }
    }

    muxc::Grid::SetColumn(textStack, 0);
    grid.Children().Append(textStack);

    if (rightControl) {
        if (auto fe = rightControl.try_as<mux::FrameworkElement>()) {
            fe.VerticalAlignment(mux::VerticalAlignment::Center);
            fe.HorizontalAlignment(mux::HorizontalAlignment::Right);
            muxc::Grid::SetColumn(fe, 1);
        }
        grid.Children().Append(rightControl);
    }

    return MakeCard(grid);
}

MainWindow::ToggleBinding MainWindow::MakeToggle(
    uint32_t automationId,
    std::wstring_view accessibleName,
    bool isOn,
    std::function<void(bool)> onChanged) {
    ToggleBinding binding;
    binding.stateLabel = muxc::TextBlock();
    binding.stateLabel.Text(isOn ? L"開啟" : L"關閉");
    binding.stateLabel.FontFamily(FontText());
    binding.stateLabel.FontSize(14.0);
    binding.stateLabel.VerticalAlignment(mux::VerticalAlignment::Center);

    binding.toggle = muxc::ToggleSwitch();
    muxa::AutomationProperties::SetAutomationId(binding.toggle, winrt::to_hstring(automationId));
    muxa::AutomationProperties::SetName(binding.toggle, accessibleName);
    binding.toggle.OnContent(winrt::box_value(L""));
    binding.toggle.OffContent(winrt::box_value(L""));
    binding.toggle.MinWidth(0.0);
    binding.toggle.Padding({0.0, 0.0, 0.0, 0.0});
    binding.toggle.IsOn(isOn);

    std::weak_ptr<MainWindow> weak = weak_from_this();
    auto stateLbl = binding.stateLabel;
    binding.toggle.Toggled([weak, stateLbl, cb = std::move(onChanged)](
                               winrt::Windows::Foundation::IInspectable const& sender,
                               mux::RoutedEventArgs const&) {
        auto ts = sender.as<muxc::ToggleSwitch>();
        const bool on = ts.IsOn();
        stateLbl.Text(on ? L"開啟" : L"關閉");
        auto self = weak.lock();
        if (!self || self->m_syncing) {
            return;
        }
        cb(on);
        self->UpdateDynamicControls();
    });

    return binding;
}

muxc::Border MainWindow::MakeBoolToggleCard(
    std::wstring_view title,
    std::wstring_view subtitle,
    uint32_t automationId,
    bool& field,
    char const* regValueName,
    ToggleBinding* outBinding,
    std::function<void(bool)> onAfterWrite) {
    auto binding = MakeToggle(
        automationId,
        title,
        field,
        [&field, regValueName, after = std::move(onAfterWrite)](bool on) {
            field = on;
            sj_settings_write_dword(regValueName, on ? 1u : 0u);
            if (after) {
                after(on);
            }
        });

    muxc::StackPanel rightPanel;
    rightPanel.Orientation(muxc::Orientation::Horizontal);
    rightPanel.Spacing(12.0);
    rightPanel.Children().Append(binding.stateLabel);
    rightPanel.Children().Append(binding.toggle);

    if (outBinding) {
        *outBinding = binding;
    }
    return MakeSettingCard(title, subtitle, rightPanel);
}

muxc::ComboBox MainWindow::MakeCombo(
    uint32_t automationId,
    std::wstring_view accessibleName,
    std::vector<std::wstring_view> const& items,
    int selectedIndex,
    std::function<void(int)> onChanged) {
    muxc::ComboBox cb;
    muxa::AutomationProperties::SetAutomationId(cb, winrt::to_hstring(automationId));
    muxa::AutomationProperties::SetName(cb, accessibleName);
    cb.FontFamily(FontText());
    cb.MinWidth(160.0);
    for (auto item : items) {
        cb.Items().Append(winrt::box_value(item));
    }
    if (selectedIndex >= 0 && selectedIndex < static_cast<int>(items.size())) {
        cb.SelectedIndex(selectedIndex);
    }

    std::weak_ptr<MainWindow> weak = weak_from_this();
    cb.SelectionChanged([weak, handler = std::move(onChanged)](
                            winrt::Windows::Foundation::IInspectable const& sender,
                            muxc::SelectionChangedEventArgs const&) {
        auto self = weak.lock();
        if (!self || self->m_syncing) {
            return;
        }
        auto combo = sender.as<muxc::ComboBox>();
        const int idx = combo.SelectedIndex();
        if (idx >= 0) {
            handler(idx);
            self->UpdateDynamicControls();
        }
    });
    return cb;
}

muxc::CheckBox MainWindow::MakeBitCheckBox(
    uint32_t automationId,
    std::wstring_view label,
    uint32_t& maskField,
    uint8_t bitIndex,
    char const* regValueName,
    std::function<void()> onAfterWrite) {
    muxc::CheckBox chk;
    muxa::AutomationProperties::SetAutomationId(chk, winrt::to_hstring(automationId));
    chk.Content(winrt::box_value(label));
    chk.FontFamily(FontText());
    chk.FontSize(13.0);
    chk.IsChecked(((maskField >> bitIndex) & 1u) != 0u);

    std::weak_ptr<MainWindow> weak = weak_from_this();
    auto handleToggle = [weak, &maskField, bitIndex, regValueName, after = std::move(onAfterWrite)](bool checked) {
        auto self = weak.lock();
        if (!self || self->m_syncing) {
            return;
        }
        const uint32_t bit = 1u << bitIndex;
        if (checked) {
            maskField |= bit;
        } else {
            maskField &= ~bit;
        }
        sj_settings_write_dword(regValueName, maskField);
        if (after) {
            after();
        }
        self->UpdateDynamicControls();
    };

    chk.Checked([handleToggle](auto&&, auto&&) { handleToggle(true); });
    chk.Unchecked([handleToggle](auto&&, auto&&) { handleToggle(false); });
    return chk;
}

mux::UIElement MainWindow::BuildPage0General() {
    auto& s = m_state.settings;

    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"一般"));

    // Section: 鍵盤
    root.Children().Append(MakeSectionHeader(L"鍵盤"));
    root.Children().Append(MakeSettingCard(
        L"按鍵習慣",
        L"選擇注音與功能鍵的操作方式",
        MakeCombo(201, L"按鍵習慣", {L"Mac", L"微軟注音"}, s.key_scheme, [&s](int idx) {
            s.key_scheme = static_cast<uint8_t>(std::clamp(idx, 0, 1));
            sj_settings_write_dword("KeyScheme", s.key_scheme);
        })));
    root.Children().Append(MakeSettingCard(
        L"鍵盤排列",
        L"選擇注音符號對應的實體鍵位",
        MakeCombo(202, L"鍵盤排列", {L"標準", L"倚天"}, s.layout, [&s](int idx) {
            s.layout = static_cast<uint8_t>(std::clamp(idx, 0, 1));
            sj_settings_write_dword("Layout", s.layout);
        })));
    {
        auto punctCombo = MakeCombo(203, L"標點排列", {L"蘋果", L"小麥"}, s.punct_layout, [&s](int idx) {
            if (s.key_scheme == 1) {
                return;
            }
            s.punct_layout = static_cast<uint8_t>(std::clamp(idx, 0, 1));
            sj_settings_write_dword("PunctLayout", s.punct_layout);
        });
        m_ctrls.punctLayoutCombo = punctCombo;
        m_ctrls.punctLayoutComboMode = 0;
        root.Children().Append(MakeSettingCard(
            L"標點排列",
            L"選擇全形標點符號的按鍵組合",
            punctCombo,
            &m_ctrls.punctSubtitle));
    }

    // Section: 半形符號
    root.Children().Append(MakeSectionHeader(L"半形符號"));
    {
        auto hpToggle = MakeToggle(204, L"部分符號使用半形", s.half_punct, [&s](bool on) {
            s.half_punct = on;
            sj_settings_write_dword("HalfPunct", on ? 1u : 0u);
        });
        m_ctrls.halfPunctToggle = hpToggle;

        muxc::Button resetBtn;
        muxa::AutomationProperties::SetAutomationId(resetBtn, L"205");
        resetBtn.Content(winrt::box_value(L"恢復預設"));
        resetBtn.FontFamily(FontText());
        std::weak_ptr<MainWindow> weak = weak_from_this();
        resetBtn.Click([weak](auto&&, auto&&) {
            auto self = weak.lock();
            if (!self) {
                return;
            }
            const uint32_t defMask = self->m_state.settings.half_punct_default_mask;
            self->m_state.settings.half_punct_mask = defMask;
            sj_settings_write_dword("HalfPunctMask", defMask);
            {
                SyncGuard guard(self->m_syncing);
                for (auto const& [bit, chk] : self->m_ctrls.halfPunctChecks) {
                    chk.IsChecked(((defMask >> bit) & 1u) != 0u);
                }
            }
            self->UpdateDynamicControls();
        });
        m_ctrls.halfPunctResetBtn = resetBtn;

        muxc::StackPanel rightStack;
        rightStack.Orientation(muxc::Orientation::Horizontal);
        rightStack.Spacing(12.0);
        rightStack.Children().Append(resetBtn);
        rightStack.Children().Append(hpToggle.stateLabel);
        rightStack.Children().Append(hpToggle.toggle);

        root.Children().Append(MakeSettingCard(
            L"部分符號使用半形",
            L"勾選下列符號按鍵時改為直接輸出半形字元",
            rightStack));
    }

    // 3 subgroup cards (2-column grid each)
    constexpr std::array<std::wstring_view, 3> kGroupTitles{{
        L"程式與指令",
        L"括號與引號",
        L"中文句讀鍵位",
    }};
    for (uint8_t grp = 0; grp < 3; ++grp) {
        muxc::StackPanel grpStack;
        grpStack.Spacing(8.0);

        muxc::TextBlock grpHeader;
        grpHeader.Text(kGroupTitles[grp]);
        grpHeader.FontFamily(FontText());
        grpHeader.FontSize(13.0);
        grpHeader.FontWeight(mut::FontWeights::SemiBold());
        grpStack.Children().Append(grpHeader);

        muxc::Grid grid;
        muxc::ColumnDefinition col0;
        col0.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
        muxc::ColumnDefinition col1;
        col1.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
        grid.ColumnDefinitions().Append(col0);
        grid.ColumnDefinitions().Append(col1);

        int localIdx = 0;
        for (size_t i = 0; i < m_state.half_punct_items.size(); ++i) {
            auto const& item = m_state.half_punct_items[i];
            if (item.group != grp) {
                continue;
            }
            const int row = localIdx / 2;
            const int col = localIdx % 2;
            if (col == 0) {
                muxc::RowDefinition rd;
                rd.Height(mux::GridLength{1.0, mux::GridUnitType::Auto});
                grid.RowDefinitions().Append(rd);
            }
            auto chk = MakeBitCheckBox(
                static_cast<uint32_t>(220 + i),
                json::Utf8ToWide(item.label),
                s.half_punct_mask,
                item.bit,
                "HalfPunctMask");
            chk.Margin({0.0, 2.0, 8.0, 2.0});
            muxc::Grid::SetRow(chk, row);
            muxc::Grid::SetColumn(chk, col);
            grid.Children().Append(chk);
            m_ctrls.halfPunctChecks.emplace_back(item.bit, chk);
            ++localIdx;
        }
        grpStack.Children().Append(grid);

        if (grp == 2) {
            muxc::TextBlock etenNote;
            muxa::AutomationProperties::SetAutomationId(etenNote, L"209");
            etenNote.Text(L"倚天排列下 '、= 為注音鍵，維持注音。");
            etenNote.FontFamily(FontText());
            etenNote.FontSize(12.0);
            etenNote.TextWrapping(mux::TextWrapping::Wrap);
            if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { etenNote.Foreground(br); }
            m_themedSubtitles.push_back(etenNote);
            m_ctrls.etenNote = etenNote;
            grpStack.Children().Append(etenNote);
        }

        root.Children().Append(MakeCard(grpStack));
    }

    // Section: 聊天／書面
    root.Children().Append(MakeSectionHeader(L"聊天／書面"));
    root.Children().Append(MakeSettingCard(
        L"切換方式",
        L"選擇依目前應用程式自動切換或固定使用單一語言風格",
        MakeCombo(206, L"切換方式", {L"依 App 自動", L"一律聊天", L"一律書面"}, s.profile_mode, [&s](int idx) {
            s.profile_mode = static_cast<uint8_t>(std::clamp(idx, 0, 2));
            sj_settings_write_dword("ProfileMode", s.profile_mode);
        })));

    // Card: 個別設定的 App
    {
        muxc::StackPanel cardStack;
        cardStack.Spacing(10.0);

        muxc::TextBlock titleTb;
        titleTb.Text(L"個別設定的 App");
        titleTb.FontFamily(FontText());
        titleTb.FontSize(14.0);
        titleTb.FontWeight(mut::FontWeights::Normal());
        cardStack.Children().Append(titleTb);

        muxc::TextBlock subTb;
        subTb.Text(L"於「依 App 自動」時生效，最多 256 筆（可輸入或從目前執行中的程式挑選）");
        subTb.FontFamily(FontText());
        subTb.FontSize(12.0);
        subTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { subTb.Foreground(br); }
        m_themedSubtitles.push_back(subTb);
        cardStack.Children().Append(subTb);

        // Input row
        muxc::Grid inputGrid;
        inputGrid.ColumnSpacing(8.0);
        {
            muxc::ColumnDefinition c0;
            c0.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
            muxc::ColumnDefinition c1;
            c1.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
            muxc::ColumnDefinition c2;
            c2.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
            muxc::ColumnDefinition c3;
            c3.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
            inputGrid.ColumnDefinitions().Append(c0);
            inputGrid.ColumnDefinitions().Append(c1);
            inputGrid.ColumnDefinitions().Append(c2);
            inputGrid.ColumnDefinitions().Append(c3);
        }

        muxc::ComboBox inputCb;
        muxa::AutomationProperties::SetAutomationId(inputCb, L"210");
        muxa::AutomationProperties::SetName(inputCb, L"程式名稱");
        inputCb.IsEditable(true);
        inputCb.PlaceholderText(L"輸入程式名稱（如 notepad.exe）或挑選");
        inputCb.FontFamily(FontText());
        inputCb.HorizontalAlignment(mux::HorizontalAlignment::Stretch);
        for (auto const& app : m_state.running_apps) {
            inputCb.Items().Append(winrt::box_value(json::Utf8ToHstring(app)));
        }
        m_ctrls.appInputCombo = inputCb;
        muxc::Grid::SetColumn(inputCb, 0);

        muxc::ComboBox modeCb;
        muxa::AutomationProperties::SetAutomationId(modeCb, L"211");
        muxa::AutomationProperties::SetName(modeCb, L"風格");
        modeCb.FontFamily(FontText());
        modeCb.MinWidth(96.0);
        modeCb.Items().Append(winrt::box_value(L"聊天"));
        modeCb.Items().Append(winrt::box_value(L"書面"));
        modeCb.SelectedIndex(0);
        m_ctrls.appModeCombo = modeCb;
        muxc::Grid::SetColumn(modeCb, 1);

        std::weak_ptr<MainWindow> weak = weak_from_this();

        muxc::Button addBtn;
        muxa::AutomationProperties::SetAutomationId(addBtn, L"212");
        addBtn.Content(winrt::box_value(L"加入"));
        addBtn.FontFamily(FontText());
        TryApplyAccentButtonStyle(addBtn);
        addBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->AddAppProfile();
            }
        });
        muxc::Grid::SetColumn(addBtn, 2);

        muxc::Button refreshBtn;
        muxa::AutomationProperties::SetAutomationId(refreshBtn, L"214");
        refreshBtn.Content(winrt::box_value(L"重整"));
        refreshBtn.FontFamily(FontText());
        refreshBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->RefreshRunningApps();
            }
        });
        muxc::Grid::SetColumn(refreshBtn, 3);

        inputGrid.Children().Append(inputCb);
        inputGrid.Children().Append(modeCb);
        inputGrid.Children().Append(addBtn);
        inputGrid.Children().Append(refreshBtn);
        cardStack.Children().Append(inputGrid);

        muxc::TextBlock hintTb;
        muxa::AutomationProperties::SetAutomationId(hintTb, L"215");
        hintTb.FontFamily(FontText());
        hintTb.FontSize(12.0);
        hintTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto errBrush = ThemeBrush(L"SystemFillColorCriticalBrush")) {
            hintTb.Foreground(errBrush);
        } else {
            hintTb.Foreground(muxm::SolidColorBrush(winrt::Windows::UI::Color{255, 196, 43, 28}));
        }
        hintTb.Visibility(mux::Visibility::Collapsed);
        m_ctrls.appHint = hintTb;
        cardStack.Children().Append(hintTb);

        muxc::ListView lv;
        muxa::AutomationProperties::SetAutomationId(lv, L"207");
        muxa::AutomationProperties::SetName(lv, L"已設定的 App 清單");
        lv.SelectionMode(muxc::ListViewSelectionMode::Single);
        lv.Height(156.0);
        if (auto br = ThemeBrush(L"CardStrokeColorDefaultBrush")) { lv.BorderBrush(br); }
        lv.BorderThickness({1.0, 1.0, 1.0, 1.0});
        lv.CornerRadius({4.0, 4.0, 4.0, 4.0});
        lv.DoubleTapped([weak](auto&&, mux::Input::DoubleTappedRoutedEventArgs const&) {
            if (auto self = weak.lock()) {
                self->ToggleSelectedAppProfile();
            }
        });
        m_ctrls.appList = lv;
        RepopulateAppProfiles();
        cardStack.Children().Append(lv);

        muxc::StackPanel btnRow;
        btnRow.Orientation(muxc::Orientation::Horizontal);
        btnRow.Spacing(8.0);

        muxc::Button toggleBtn;
        muxa::AutomationProperties::SetAutomationId(toggleBtn, L"213");
        toggleBtn.Content(winrt::box_value(L"切換聊天／書面"));
        toggleBtn.FontFamily(FontText());
        toggleBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->ToggleSelectedAppProfile();
            }
        });
        m_ctrls.appToggleBtn = toggleBtn;

        muxc::Button removeBtn;
        muxa::AutomationProperties::SetAutomationId(removeBtn, L"208");
        removeBtn.Content(winrt::box_value(L"移除選取的 App"));
        removeBtn.FontFamily(FontText());
        removeBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->RemoveSelectedAppProfile();
            }
        });
        m_ctrls.appRemoveBtn = removeBtn;

        btnRow.Children().Append(toggleBtn);
        btnRow.Children().Append(removeBtn);
        cardStack.Children().Append(btnRow);

        root.Children().Append(MakeCard(cardStack));
    }

    return root;
}

void MainWindow::RepopulateAppProfiles(std::optional<std::string_view> selectName) {
    if (!m_ctrls.appList) {
        return;
    }
    SyncGuard guard(m_syncing);
    m_ctrls.appList.Items().Clear();
    int selectIdx = -1;
    auto const& list = m_state.settings.app_profiles;
    for (size_t i = 0; i < list.size(); ++i) {
        auto const& entry = list[i];
        std::wstring text = json::Utf8ToWide(entry.name);
        text += (entry.mode == 0) ? L"  ·  聊天" : L"  ·  書面";
        muxc::ListViewItem lvi;
        lvi.Content(winrt::box_value(text));
        lvi.FontFamily(FontText());
        lvi.FontSize(13.0);
        m_ctrls.appList.Items().Append(lvi);
        if (selectName && entry.name == *selectName) {
            selectIdx = static_cast<int>(i);
        }
    }
    if (selectIdx >= 0) {
        m_ctrls.appList.SelectedIndex(selectIdx);
    }
}

void MainWindow::AddAppProfile() {
    if (!m_ctrls.appInputCombo || !m_ctrls.appModeCombo || !m_ctrls.appHint) {
        return;
    }
    const std::string raw = json::WideToUtf8(m_ctrls.appInputCombo.Text());
    const int modeIdx = m_ctrls.appModeCombo.SelectedIndex();
    const uint32_t mode = (modeIdx == 1) ? 1u : 0u;

    char* sanitizedRaw = nullptr;
    char* errRaw = nullptr;
    const int32_t ok = sj_settings_upsert_app_profile(raw.c_str(), mode, &sanitizedRaw, &errRaw);
    FfiString sanitized(sanitizedRaw);
    FfiString errMsg(errRaw);

    if (!ok) {
        m_ctrls.appHint.Text(
            errMsg.ptr ? json::Utf8ToHstring(errMsg.View()) : winrt::hstring(L"寫入設定失敗。"));
        m_ctrls.appHint.Visibility(mux::Visibility::Visible);
        return;
    }

    const std::string clean(sanitized.View());
    auto& profiles = m_state.settings.app_profiles;
    auto it = std::find_if(profiles.begin(), profiles.end(), [&clean](AppProfileEntry const& e) {
        return e.name == clean;
    });
    if (it != profiles.end()) {
        it->mode = static_cast<uint8_t>(mode);
    } else {
        profiles.push_back(AppProfileEntry{clean, static_cast<uint8_t>(mode)});
        std::sort(profiles.begin(), profiles.end(), [](AppProfileEntry const& a, AppProfileEntry const& b) {
            return a.name < b.name;
        });
    }

    RepopulateAppProfiles(clean);
    {
        SyncGuard guard(m_syncing);
        m_ctrls.appInputCombo.SelectedIndex(-1);
        m_ctrls.appInputCombo.Text(L"");
    }
    m_ctrls.appHint.Text(L"");
    m_ctrls.appHint.Visibility(mux::Visibility::Collapsed);
    UpdateDynamicControls();
}

void MainWindow::ToggleSelectedAppProfile() {
    if (!m_ctrls.appList || !m_ctrls.appHint) {
        return;
    }
    const int idx = m_ctrls.appList.SelectedIndex();
    auto& profiles = m_state.settings.app_profiles;
    if (idx < 0 || static_cast<size_t>(idx) >= profiles.size()) {
        return;
    }
    auto& entry = profiles[static_cast<size_t>(idx)];
    const uint32_t nextMode = (entry.mode == 0) ? 1u : 0u;

    char* errRaw = nullptr;
    const int32_t ok = sj_settings_upsert_app_profile(entry.name.c_str(), nextMode, nullptr, &errRaw);
    FfiString errMsg(errRaw);
    if (!ok) {
        m_ctrls.appHint.Text(
            errMsg.ptr ? json::Utf8ToHstring(errMsg.View()) : winrt::hstring(L"寫入設定失敗。"));
        m_ctrls.appHint.Visibility(mux::Visibility::Visible);
        return;
    }
    entry.mode = static_cast<uint8_t>(nextMode);
    const std::string keepName = entry.name;
    RepopulateAppProfiles(keepName);
    m_ctrls.appHint.Text(L"");
    m_ctrls.appHint.Visibility(mux::Visibility::Collapsed);
    UpdateDynamicControls();
}

void MainWindow::RemoveSelectedAppProfile() {
    if (!m_ctrls.appList || !m_ctrls.appHint) {
        return;
    }
    const int idx = m_ctrls.appList.SelectedIndex();
    auto& profiles = m_state.settings.app_profiles;
    if (idx < 0 || static_cast<size_t>(idx) >= profiles.size()) {
        return;
    }
    const std::string target = profiles[static_cast<size_t>(idx)].name;
    if (!sj_settings_delete_app_profile(target.c_str())) {
        m_ctrls.appHint.Text(L"移除失敗，請稍後再試。");
        m_ctrls.appHint.Visibility(mux::Visibility::Visible);
        return;
    }
    profiles.erase(profiles.begin() + idx);
    RepopulateAppProfiles();
    m_ctrls.appHint.Text(L"");
    m_ctrls.appHint.Visibility(mux::Visibility::Collapsed);
    UpdateDynamicControls();
}

void MainWindow::RefreshRunningApps() {
    m_state.running_apps = FetchRunningApps();
    if (!m_ctrls.appInputCombo) {
        return;
    }
    SyncGuard guard(m_syncing);
    const winrt::hstring currentText = m_ctrls.appInputCombo.Text();
    m_ctrls.appInputCombo.Items().Clear();
    for (auto const& app : m_state.running_apps) {
        m_ctrls.appInputCombo.Items().Append(winrt::box_value(json::Utf8ToHstring(app)));
    }
    m_ctrls.appInputCombo.Text(currentText);
}

mux::UIElement MainWindow::BuildPage1Candidates() {
    auto& s = m_state.settings;

    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"選字"));

    // Section: 智慧輸入與預測
    root.Children().Append(MakeSectionHeader(L"智慧輸入與預測"));
    root.Children().Append(MakeBoolToggleCard(
        L"即時預測",
        L"打字過程中於候選列即時顯示後續詞彙預測",
        301,
        s.prediction,
        "Prediction"));
    root.Children().Append(MakeBoolToggleCard(
        L"在瀏覽器裡，第一個字不顯示預測",
        L"減少在網址列與搜尋框輸入單字時的干擾",
        302,
        s.browser_first_syllable,
        "BrowserFirstSyllable",
        &m_ctrls.browserFirstToggle));

    // Card: 可省略韻母 + divider + examples + try box (327)
    {
        auto abbrevBinding = MakeToggle(
            303,
            L"可省略韻母",
            s.abbreviation,
            [&s](bool on) {
                s.abbreviation = on;
                sj_settings_write_dword("Abbreviation", on ? 1u : 0u);
            });
        m_ctrls.abbrevToggle = abbrevBinding;

        muxc::StackPanel cardStack;
        cardStack.Spacing(10.0);

        muxc::Grid topGrid;
        {
            muxc::ColumnDefinition c0;
            c0.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
            muxc::ColumnDefinition c1;
            c1.Width(mux::GridLength{1.0, mux::GridUnitType::Auto});
            topGrid.ColumnDefinitions().Append(c0);
            topGrid.ColumnDefinitions().Append(c1);
        }
        muxc::StackPanel leftText;
        leftText.Spacing(2.0);
        leftText.Margin({0.0, 0.0, 16.0, 0.0});
        muxc::TextBlock tTb;
        tTb.Text(L"可省略韻母");
        tTb.FontFamily(FontText());
        tTb.FontSize(14.0);
        tTb.FontWeight(mut::FontWeights::Normal());
        muxc::TextBlock sTb;
        sTb.Text(L"只打聲母、不打聲調也能從預測列選詞；開著時中英混打不作用。");
        sTb.FontFamily(FontText());
        sTb.FontSize(12.0);
        sTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { sTb.Foreground(br); }
        m_themedSubtitles.push_back(sTb);
        leftText.Children().Append(tTb);
        leftText.Children().Append(sTb);
        muxc::Grid::SetColumn(leftText, 0);

        muxc::StackPanel rightStack;
        rightStack.Orientation(muxc::Orientation::Horizontal);
        rightStack.Spacing(12.0);
        rightStack.VerticalAlignment(mux::VerticalAlignment::Center);
        rightStack.Children().Append(abbrevBinding.stateLabel);
        rightStack.Children().Append(abbrevBinding.toggle);
        muxc::Grid::SetColumn(rightStack, 1);

        topGrid.Children().Append(leftText);
        topGrid.Children().Append(rightStack);
        cardStack.Children().Append(topGrid);

        muxc::Border divider;
        divider.Height(1.0);
        if (auto br = ThemeBrush(L"CardStrokeColorDefaultBrush")) { divider.Background(br); }
        m_themedDividers.push_back(divider);
        cardStack.Children().Append(divider);

        muxc::TextBlock exTb;
        exTb.Text(L"範例：ㄇ ㄊ → 明天　｜　ㄇ ㄅ ㄈ → 沒辦法　｜　ㄗㄨㄟ ㄐㄧㄣ → 最近");
        exTb.FontFamily(FontText());
        exTb.FontSize(12.0);
        exTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { exTb.Foreground(br); }
        m_themedSubtitles.push_back(exTb);
        cardStack.Children().Append(exTb);

        muxc::TextBox tryBox;
        muxa::AutomationProperties::SetAutomationId(tryBox, L"327");
        muxa::AutomationProperties::SetName(tryBox, L"在這裡試打");
        tryBox.PlaceholderText(L"在這裡試打");
        tryBox.FontFamily(FontText());
        cardStack.Children().Append(tryBox);

        root.Children().Append(MakeCard(cardStack));
    }

    // Section: 中英混打與切換 (NO 308/309 single-Shift!)
    root.Children().Append(MakeSectionHeader(L"中英混打與切換"));
    root.Children().Append(MakeBoolToggleCard(
        L"中英混打",
        L"無需切換輸入法即可直接輸入常用英文單字（僅標準排列支援）",
        304,
        s.english,
        "English",
        &m_ctrls.englishToggle));
    root.Children().Append(MakeBoolToggleCard(
        L"快打時鍵序顛倒不當英文",
        L"避免快速連打注音時因按鍵重疊誤判為英文",
        305,
        s.english_reversal_guard,
        "EnglishReversalGuard",
        &m_ctrls.engRevGuardToggle));
    root.Children().Append(MakeBoolToggleCard(
        L"依按鍵順序判斷英文",
        L"依實際鍵盤順序辨識英文拼字",
        306,
        s.english_key_order,
        "EnglishKeyOrder",
        &m_ctrls.engKeyOrderToggle));
    root.Children().Append(MakeBoolToggleCard(
        L"重打同一個位置算英文",
        L"在同一組聲韻位置重複按鍵時視為英文輸入",
        307,
        s.english_overwrite,
        "EnglishOverwrite",
        &m_ctrls.engOverwriteToggle));
    root.Children().Append(MakeBoolToggleCard(
        L"中英文之間自動加空格",
        L"送出混合中英文句子時自動補上空白分隔",
        310,
        s.cjk_spacing,
        "CjkSpacing"));

    // Section: 候選詞排序與語意
    root.Children().Append(MakeSectionHeader(L"候選詞排序與語意"));
    root.Children().Append(MakeBoolToggleCard(
        L"避免把敏感字詞排在前面",
        L"降低不雅或敏感詞彙在預設候選中的排序",
        311,
        s.demote_sensitive,
        "DemoteSensitive"));
    root.Children().Append(MakeBoolToggleCard(
        L"語意校正",
        L"依前後文語意重新排序候選詞",
        312,
        s.rerank,
        "Rerank",
        &m_ctrls.rerankToggle));
    {
        auto combo = MakeCombo(
            313,
            L"語意校正強度",
            {L"保守", L"標準", L"積極"},
            s.rerank_level,
            [&s](int idx) {
                s.rerank_level = static_cast<uint8_t>(std::clamp(idx, 0, 2));
                sj_settings_write_dword("RerankLevel", s.rerank_level);
            });
        m_ctrls.rerankLevelCombo = combo;
        root.Children().Append(MakeSettingCard(
            L"語意校正強度",
            L"調整語意模型介入候選排序的幅度",
            combo));
    }

    // Section: 詞包
    root.Children().Append(MakeSectionHeader(L"詞包"));
    {
        std::wstring acgSub = L"擴充作品名稱、角色與 ACG 常用詞彙";
        if (m_state.acg_date && !m_state.acg_date->empty()) {
            acgSub = L"資料更新至 " + json::Utf8ToWide(*m_state.acg_date) + L"（維基百科）";
        }
        auto acgBinding = MakeToggle(314, L"動漫與遊戲詞", s.pack_acg, [&s](bool on) {
            s.pack_acg = on;
            sj_settings_write_dword("PackAcg", on ? 1u : 0u);
        });
        muxc::StackPanel rightStack;
        rightStack.Orientation(muxc::Orientation::Horizontal);
        rightStack.Spacing(12.0);
        rightStack.Children().Append(acgBinding.stateLabel);
        rightStack.Children().Append(acgBinding.toggle);
        muxc::TextBlock acgSubTb;
        root.Children().Append(MakeSettingCard(L"動漫與遊戲詞", acgSub, rightStack, &acgSubTb));
        if (m_state.acg_date && !m_state.acg_date->empty()) {
            muxa::AutomationProperties::SetAutomationId(acgSubTb, L"319");
        }
    }
    root.Children().Append(MakeBoolToggleCard(L"經典台詞", L"收錄常見影劇、動漫與網路名言句型", 315, s.pack_quotes, "PackQuotes"));
    root.Children().Append(MakeBoolToggleCard(L"資訊與 AI 詞", L"收錄程式開發、雲端與人工智慧專有名詞", 316, s.pack_it, "PackIt"));
    root.Children().Append(MakeBoolToggleCard(L"迷因與實況用語", L"收錄網路社群與實況常見用語", 317, s.pack_meme, "PackMeme"));
    root.Children().Append(MakeBoolToggleCard(L"美妝與保養詞", L"收錄彩妝、保養品與成分常見詞彙", 318, s.pack_beauty, "PackBeauty"));

    // Section: 模糊輸入
    root.Children().Append(MakeSectionHeader(L"模糊輸入"));
    {
        constexpr std::array<std::wstring_view, 6> kFuzzyLabels{{
            L"ㄣ／ㄥ",
            L"ㄓ／ㄗ",
            L"ㄔ／ㄘ",
            L"ㄕ／ㄙ",
            L"鄰鍵打錯",
            L"單一注音打錯",
        }};
        muxc::Grid grid;
        muxc::ColumnDefinition col0;
        col0.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
        muxc::ColumnDefinition col1;
        col1.Width(mux::GridLength{1.0, mux::GridUnitType::Star});
        grid.ColumnDefinitions().Append(col0);
        grid.ColumnDefinitions().Append(col1);

        for (uint8_t bit = 0; bit < 6; ++bit) {
            const int row = bit / 2;
            const int col = bit % 2;
            if (col == 0) {
                muxc::RowDefinition rd;
                rd.Height(mux::GridLength{1.0, mux::GridUnitType::Auto});
                grid.RowDefinitions().Append(rd);
            }
            auto chk = MakeBitCheckBox(
                static_cast<uint32_t>(320 + bit),
                kFuzzyLabels[bit],
                s.fuzzy_flags,
                bit,
                "FuzzyFlags");
            chk.Margin({0.0, 2.0, 8.0, 2.0});
            muxc::Grid::SetRow(chk, row);
            muxc::Grid::SetColumn(chk, col);
            grid.Children().Append(chk);
            if (bit == 4) {
                m_ctrls.fuzzyAdjacentCheck = chk;
            }
        }
        root.Children().Append(MakeCard(grid));
    }
    root.Children().Append(MakeBoolToggleCard(
        L"變調與口語讀音",
        L"容許常見口語讀音與三聲變調",
        326,
        s.tone3_sandhi,
        "Tone3Sandhi"));

    return root;
}

mux::UIElement MainWindow::BuildPage2Appearance() {
    auto& s = m_state.settings;

    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"外觀"));

    root.Children().Append(MakeSettingCard(
        L"候選窗方向",
        L"設定候選字詞列表的排列方向",
        MakeCombo(401, L"候選窗方向", {L"橫排", L"直排"}, s.candidate_vertical ? 1 : 0, [&s](int idx) {
            s.candidate_vertical = (idx == 1);
            sj_settings_write_dword("CandidateVertical", s.candidate_vertical ? 1u : 0u);
        })));

    root.Children().Append(MakeSettingCard(
        L"系統主題",
        L"Windows 版候選窗採純色淺／深主題，自動跟隨系統外觀。",
        nullptr));

    return root;
}

mux::UIElement MainWindow::BuildPage3Memory() {
    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"選字記憶"));

    // Card: 目前狀態
    {
        muxc::StackPanel cardStack;
        cardStack.Spacing(4.0);
        muxc::TextBlock hdr;
        hdr.Text(L"目前狀態");
        hdr.FontFamily(FontText());
        hdr.FontSize(14.0);
        hdr.FontWeight(mut::FontWeights::Normal());
        cardStack.Children().Append(hdr);

        muxc::TextBlock statusTb;
        muxa::AutomationProperties::SetAutomationId(statusTb, L"501");
        statusTb.Text(json::Utf8ToHstring(m_state.host.memory_status_text));
        statusTb.FontFamily(FontText());
        statusTb.FontSize(12.0);
        statusTb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { statusTb.Foreground(br); }
        m_themedSubtitles.push_back(statusTb);
        m_ctrls.memoryStatus = statusTb;
        cardStack.Children().Append(statusTb);

        root.Children().Append(MakeCard(cardStack));
    }

    // Card: 清除選字記憶
    {
        muxc::Button clearBtn;
        muxa::AutomationProperties::SetAutomationId(clearBtn, L"502");
        clearBtn.Content(winrt::box_value(L"清除選字記憶…"));
        clearBtn.FontFamily(FontText());
        std::weak_ptr<MainWindow> weak = weak_from_this();
        clearBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->RunClearLearningFlow();
            }
        });

        root.Children().Append(MakeSettingCard(
            L"清除選字記憶",
            L"選字記憶僅存放於本機使用者目錄（%LOCALAPPDATA%），不會漫遊或上傳；清除不會影響 Windows 備份或陰影複製中的歷史副本。",
            clearBtn));
    }

    return root;
}

winrt::fire_and_forget MainWindow::RunClearLearningFlow() {
    if (m_dialogOpen || !m_rootGrid.XamlRoot()) {
        co_return;
    }
    m_dialogOpen = true;
    auto weak = weak_from_this();

    muxc::ContentDialog confirm;
    confirm.XamlRoot(m_rootGrid.XamlRoot());
    confirm.Language(L"zh-TW");
    confirm.FontFamily(FontText());
    confirm.Title(winrt::box_value(L"清除選字記憶？"));
    {
        muxc::TextBlock body;
        body.Text(L"確定要清除所有已學習的選字記憶嗎？此操作無法復原。");
        body.FontFamily(FontText());
        body.TextWrapping(mux::TextWrapping::Wrap);
        confirm.Content(body);
    }
    confirm.PrimaryButtonText(L"清除");
    confirm.CloseButtonText(L"取消");
    confirm.DefaultButton(muxc::ContentDialogButton::Close);

    auto res = muxc::ContentDialogResult::None;
    try {
        res = co_await confirm.ShowAsync();
    } catch (...) {
        if (auto self = weak.lock()) {
            self->m_dialogOpen = false;
        }
        co_return;
    }

    auto self = weak.lock();
    if (!self) {
        co_return;
    }

    if (res == muxc::ContentDialogResult::Primary) {
        const int32_t cleared = sj_settings_clear_learning();
        muxc::ContentDialog feedback;
        feedback.XamlRoot(self->m_rootGrid.XamlRoot());
        feedback.Language(L"zh-TW");
        feedback.FontFamily(FontText());
        if (cleared) {
            feedback.Title(winrt::box_value(L"已清除選字記憶"));
            feedback.Content(winrt::box_value(L"本機選字記憶已清除完成。"));
        } else {
            feedback.Title(winrt::box_value(L"無法清除選字記憶"));
            feedback.Content(winrt::box_value(
                L"選字記憶清除失敗。可能有其他登入工作階段正在使用，或本機檔案無法存取。"));
        }
        feedback.CloseButtonText(L"確定");
        feedback.DefaultButton(muxc::ContentDialogButton::Close);
        try {
            co_await feedback.ShowAsync();
        } catch (...) {
        }
        if (auto stillAlive = weak.lock()) {
            stillAlive->m_dialogOpen = false;
            stillAlive->RefreshExternal();
        }
        co_return;
    }

    self->m_dialogOpen = false;
}

mux::UIElement MainWindow::BuildPage4Diagnostics() {
    auto& s = m_state.settings;

    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"診斷"));

    root.Children().Append(MakeBoolToggleCard(
        L"記錄偶發問題的診斷資料",
        L"只存在這台電腦的記憶體裡，不會自動送出，也不記你打的字。切換開關或結束常駐程序時會立刻清空。",
        601,
        s.diag_log,
        "DiagLog",
        &m_ctrls.diagLogToggle,
        [this](bool) {
            m_state.host.diag_empty = true;
        }));

    {
        muxc::Button copyBtn;
        muxa::AutomationProperties::SetAutomationId(copyBtn, L"602");
        copyBtn.Content(winrt::box_value(L"複製診斷紀錄…"));
        copyBtn.FontFamily(FontText());
        std::weak_ptr<MainWindow> weak = weak_from_this();
        copyBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->RunDiagPreviewFlow();
            }
        });
        m_ctrls.diagCopyBtn = copyBtn;

        root.Children().Append(MakeSettingCard(
            L"診斷紀錄預覽與複製",
            L"複製時將略過 Windows 剪貼簿歷程與雲端同步",
            copyBtn));
    }

    {
        muxc::TextBlock fb;
        fb.FontFamily(FontText());
        fb.FontSize(12.0);
        fb.TextWrapping(mux::TextWrapping::Wrap);
        if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { fb.Foreground(br); }
        fb.Visibility(mux::Visibility::Collapsed);
        fb.Margin({4.0, 4.0, 4.0, 0.0});
        m_themedSubtitles.push_back(fb);
        m_ctrls.diagFeedback = fb;
        root.Children().Append(fb);
    }

    return root;
}

winrt::fire_and_forget MainWindow::RunDiagPreviewFlow() {
    if (m_dialogOpen || !m_rootGrid.XamlRoot()) {
        co_return;
    }
    const DiagPreviewData preview = FetchDiagPreview();
    if (!preview.ok || preview.empty) {
        if (m_ctrls.diagFeedback) {
            m_ctrls.diagFeedback.Text(L"目前沒有可複製的診斷紀錄。");
            m_ctrls.diagFeedback.Visibility(mux::Visibility::Visible);
        }
        RefreshExternal();
        co_return;
    }

    m_dialogOpen = true;
    auto weak = weak_from_this();

    muxc::ContentDialog dlg;
    dlg.XamlRoot(m_rootGrid.XamlRoot());
    dlg.Language(L"zh-TW");
    dlg.FontFamily(FontText());
    dlg.Title(winrt::box_value(L"診斷紀錄預覽"));
    dlg.PrimaryButtonText(L"複製");
    dlg.CloseButtonText(L"取消");
    dlg.DefaultButton(muxc::ContentDialogButton::Primary);

    muxc::TextBlock previewTb;
    previewTb.Text(json::Utf8ToHstring(preview.text));
    previewTb.IsTextSelectionEnabled(false);
    previewTb.FontFamily(FontMono());
    previewTb.FontSize(12.0);
    previewTb.TextWrapping(mux::TextWrapping::Wrap);

    muxc::ScrollViewer scroller;
    scroller.VerticalScrollBarVisibility(muxc::ScrollBarVisibility::Auto);
    scroller.HorizontalScrollBarVisibility(muxc::ScrollBarVisibility::Disabled);
    scroller.MaxHeight(340.0);
    scroller.Content(previewTb);

    muxc::Border box;
    box.MinWidth(460.0);
    if (auto br = ThemeBrush(L"CardStrokeColorDefaultBrush")) { box.BorderBrush(br); }
    box.BorderThickness({1.0, 1.0, 1.0, 1.0});
    box.CornerRadius({4.0, 4.0, 4.0, 4.0});
    box.Padding({10.0, 8.0, 10.0, 8.0});
    box.Child(scroller);
    dlg.Content(box);

    auto res = muxc::ContentDialogResult::None;
    try {
        res = co_await dlg.ShowAsync();
    } catch (...) {
        if (auto self = weak.lock()) {
            self->m_dialogOpen = false;
        }
        co_return;
    }

    auto self = weak.lock();
    if (!self) {
        co_return;
    }
    self->m_dialogOpen = false;

    if (res == muxc::ContentDialogResult::Primary) {
        const int32_t rc = sj_settings_copy_diag_checked(
            reinterpret_cast<intptr_t>(self->m_hwnd),
            preview.clear_gen,
            preview.text.c_str());
        if (self->m_ctrls.diagFeedback) {
            if (rc == 1) {
                self->m_ctrls.diagFeedback.Text(L"已複製診斷紀錄到剪貼簿（已套用隱私保護標記）。");
            } else if (rc == 0) {
                self->m_ctrls.diagFeedback.Text(L"診斷紀錄在複製前已變動或清空，已取消複製。");
            } else {
                self->m_ctrls.diagFeedback.Text(L"複製診斷紀錄到剪貼簿失敗。");
            }
            self->m_ctrls.diagFeedback.Visibility(mux::Visibility::Visible);
        }
    }
    self->RefreshExternal();
}

mux::UIElement MainWindow::BuildPage5About() {
    auto& u = m_state.update;

    muxc::StackPanel root;
    root.Padding({32.0, 20.0, 32.0, 32.0});
    root.Spacing(6.0);
    root.MaxWidth(820.0);
    root.HorizontalAlignment(mux::HorizontalAlignment::Stretch);

    root.Children().Append(MakePageTitle(L"關於"));

    // Product card
    {
        muxc::Button siteBtn;
        muxa::AutomationProperties::SetAutomationId(siteBtn, L"701");
        siteBtn.Content(winrt::box_value(L"開啟網站（bopomola.dev）"));
        siteBtn.FontFamily(FontText());
        std::weak_ptr<MainWindow> weak = weak_from_this();
        siteBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                sj_settings_open_website(reinterpret_cast<intptr_t>(self->m_hwnd));
            }
        });

        std::wstring verSub = L"版本：" + json::Utf8ToWide(sj_settings_app_version());
        root.Children().Append(MakeSettingCard(
            json::Utf8ToWide(sj_settings_product_name()),
            verSub,
            siteBtn));
    }

    // Section: 更新
    root.Children().Append(MakeSectionHeader(L"更新"));
    {
        auto autoChk = MakeToggle(702, L"自動檢查更新", u.auto_check, [&u](bool on) {
            u.auto_check = on;
            sj_settings_write_update_flag(0, on ? 1 : 0);
        });
        m_ctrls.autoCheckToggle = autoChk;
        muxc::StackPanel rp;
        rp.Orientation(muxc::Orientation::Horizontal);
        rp.Spacing(12.0);
        rp.Children().Append(autoChk.stateLabel);
        rp.Children().Append(autoChk.toggle);
        root.Children().Append(MakeSettingCard(
            L"自動檢查更新",
            L"定期檢查是否有新版本可供下載",
            rp));
    }
    {
        auto notifyChk = MakeToggle(703, L"有新版本時顯示系統通知", u.notify, [&u](bool on) {
            u.notify = on;
            sj_settings_write_update_flag(1, on ? 1 : 0);
        });
        m_ctrls.notifyToggle = notifyChk;
        muxc::StackPanel rp;
        rp.Orientation(muxc::Orientation::Horizontal);
        rp.Spacing(12.0);
        rp.Children().Append(notifyChk.stateLabel);
        rp.Children().Append(notifyChk.toggle);
        root.Children().Append(MakeSettingCard(
            L"有新版本時顯示系統通知",
            L"發現新版本時透過系統通知提醒",
            rp));
    }

    // Update action card
    {
        muxc::StackPanel cardStack;
        cardStack.Spacing(10.0);

        muxc::TextBlock statusTb;
        muxa::AutomationProperties::SetAutomationId(statusTb, L"704");
        statusTb.Text(FormatUpdateStatusText(u, m_checkingUpdate));
        statusTb.FontFamily(FontText());
        statusTb.FontSize(13.0);
        statusTb.TextWrapping(mux::TextWrapping::Wrap);
        m_ctrls.updateStatus = statusTb;
        cardStack.Children().Append(statusTb);

        muxc::StackPanel btnRow;
        btnRow.Orientation(muxc::Orientation::Horizontal);
        btnRow.Spacing(8.0);

        std::weak_ptr<MainWindow> weak = weak_from_this();

        muxc::Button checkBtn;
        muxa::AutomationProperties::SetAutomationId(checkBtn, L"705");
        checkBtn.Content(winrt::box_value(L"立即檢查更新"));
        checkBtn.FontFamily(FontText());
        checkBtn.Click([weak](auto&&, auto&&) {
            if (auto self = weak.lock()) {
                self->StartUpdateCheck();
            }
        });
        m_ctrls.checkNowBtn = checkBtn;

        muxc::Button dlBtn;
        muxa::AutomationProperties::SetAutomationId(dlBtn, L"706");
        dlBtn.Content(winrt::box_value(L"前往下載"));
        dlBtn.FontFamily(FontText());
        TryApplyAccentButtonStyle(dlBtn);
        dlBtn.Visibility(mux::Visibility::Collapsed);
        dlBtn.Click([weak](auto&&, auto&&) {
            auto self = weak.lock();
            if (!self) {
                return;
            }
            auto const& upd = self->m_state.update;
            if (upd.status == "available" && upd.has_available_version) {
                sj_settings_open_download_page(
                    reinterpret_cast<intptr_t>(self->m_hwnd),
                    upd.avail_major,
                    upd.avail_minor,
                    upd.avail_patch);
            }
        });
        m_ctrls.downloadBtn = dlBtn;

        btnRow.Children().Append(checkBtn);
        btnRow.Children().Append(dlBtn);
        cardStack.Children().Append(btnRow);

        root.Children().Append(MakeCard(cardStack));
    }

    // Section: 語言模型（data\models.tsv）
    root.Children().Append(MakeSectionHeader(L"語言模型（data\\models.tsv）"));
    {
        muxc::StackPanel modelsStack;
        modelsStack.Spacing(4.0);
        if (m_state.models.empty()) {
            muxc::TextBlock emptyTb;
            emptyTb.Text(L"未找到 data\\models.tsv。");
            emptyTb.FontFamily(FontText());
            emptyTb.FontSize(12.0);
            if (auto br = ThemeBrush(L"TextFillColorSecondaryBrush")) { emptyTb.Foreground(br); }
            m_themedSubtitles.push_back(emptyTb);
            modelsStack.Children().Append(emptyTb);
        } else {
            for (auto const& m : m_state.models) {
                std::wstring line =
                    json::Utf8ToWide(m.code) + L"  ·  " +
                    json::Utf8ToWide(m.role) + L"  ·  " +
                    json::Utf8ToWide(m.file) + L" (" +
                    json::Utf8ToWide(m.sha256_short) + L")";
                muxc::TextBlock rowTb;
                rowTb.Text(line);
                rowTb.FontFamily(FontText());
                rowTb.FontSize(12.0);
                rowTb.TextWrapping(mux::TextWrapping::Wrap);
                modelsStack.Children().Append(rowTb);
            }
        }
        root.Children().Append(MakeCard(modelsStack));
    }

    // Bottom card: 開放原始碼授權
    root.Children().Append(MakeSettingCard(
        L"開放原始碼授權",
        L"程式以 Apache-2.0 授權釋出；詞庫與模型的授權與出處位於安裝資料夾的 LICENSES。",
        nullptr));

    return root;
}

void MainWindow::StartUpdateCheck() {
    if (m_checkingUpdate || !m_dispatcher) {
        return;
    }
    m_checkingUpdate = true;
    UpdateDynamicControls();

    std::weak_ptr<MainWindow> weak = weak_from_this();
    auto dispatcher = m_dispatcher;
    std::thread([weak, dispatcher]() {
        auto result = RunBlockingUpdateCheck();
        dispatcher.TryEnqueue([weak, result = std::move(result)]() {
            auto self = weak.lock();
            if (!self) {
                return;
            }
            self->m_checkingUpdate = false;
            if (result) {
                self->m_state.update.status = result->status;
                self->m_state.update.has_available_version = result->has_available_version;
                self->m_state.update.avail_major = result->avail_major;
                self->m_state.update.avail_minor = result->avail_minor;
                self->m_state.update.avail_patch = result->avail_patch;
                self->m_state.update.status_text = result->status_text;
            } else {
                self->m_state.update.status = "error";
                self->m_state.update.has_available_version = false;
                self->m_state.update.status_text = "更新狀態：檢查更新失敗，請稍後再試。";
            }
            self->UpdateDynamicControls();
        });
    }).detach();
}

} // namespace sj
