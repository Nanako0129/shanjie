#pragma once

#include "main_window.h"

namespace sj {

struct App : winrt::Microsoft::UI::Xaml::ApplicationT<
                 App,
                 winrt::Microsoft::UI::Xaml::Markup::IXamlMetadataProvider> {
    explicit App(HINSTANCE hInstance) noexcept;

    void OnLaunched(winrt::Microsoft::UI::Xaml::LaunchActivatedEventArgs const& args);

    winrt::Microsoft::UI::Xaml::Markup::IXamlType GetXamlType(
        winrt::Windows::UI::Xaml::Interop::TypeName const& type);
    winrt::Microsoft::UI::Xaml::Markup::IXamlType GetXamlType(
        winrt::hstring const& fullName);
    winrt::com_array<winrt::Microsoft::UI::Xaml::Markup::XmlnsDefinition> GetXmlnsDefinitions();

private:
    HINSTANCE m_hInstance = nullptr;
    winrt::Microsoft::UI::Xaml::XamlTypeInfo::XamlControlsXamlMetaDataProvider m_provider;
    std::shared_ptr<MainWindow> m_mainWindow;
};

} // namespace sj
