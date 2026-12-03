#include "pch.h"
#include "app.h"

namespace sj {

namespace mux = winrt::Microsoft::UI::Xaml;
namespace muxc = winrt::Microsoft::UI::Xaml::Controls;
namespace muxm = winrt::Microsoft::UI::Xaml::Media;

App::App(HINSTANCE hInstance) noexcept : m_hInstance(hInstance) {}

void App::OnLaunched(mux::LaunchActivatedEventArgs const&) {
    try {
        muxc::XamlControlsResources xamlResources;
        Resources().MergedDictionaries().Append(xamlResources);

        // Fix bold/semibold CJK font fallback so WinUI never falls back to SimSun/PMingLiU.
        Resources().Insert(
            winrt::box_value(L"ContentControlThemeFontFamily"),
            muxm::FontFamily(L"Segoe UI Variable Text, Microsoft JhengHei UI"));

        m_mainWindow = MainWindow::Create(m_hInstance);
        m_mainWindow->Show();
    } catch (winrt::hresult_error const& e) {
        ExitProcess(static_cast<uint32_t>(e.code().value));
    } catch (...) {
        ExitProcess(1);
    }
}

mux::Markup::IXamlType App::GetXamlType(
    winrt::Windows::UI::Xaml::Interop::TypeName const& type) {
    return m_provider.GetXamlType(type);
}

mux::Markup::IXamlType App::GetXamlType(winrt::hstring const& fullName) {
    return m_provider.GetXamlType(fullName);
}

winrt::com_array<mux::Markup::XmlnsDefinition> App::GetXmlnsDefinitions() {
    return m_provider.GetXmlnsDefinitions();
}

} // namespace sj

int WINAPI wWinMain(HINSTANCE hInstance, HINSTANCE, PWSTR, int) {
    const int32_t preflight = sj_settings_preflight_and_headless();
    if (preflight != SJ_SETTINGS_LAUNCH_GUI) {
        return static_cast<int>(preflight);
    }

    winrt::init_apartment(winrt::apartment_type::single_threaded);

    winrt::Microsoft::UI::Xaml::Application::Start(
        [hInstance](auto&&) {
            winrt::make<sj::App>(hInstance);
        });
    return 0;
}
