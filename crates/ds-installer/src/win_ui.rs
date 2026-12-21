pub const DPI_INIT_PS: &str = r##"$ErrorActionPreference = 'Stop'
if (-not ('DsDpiNative' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class DsDpiNative {
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("shcore.dll")]
    public static extern int SetProcessDpiAwareness(int value);
    [DllImport("user32.dll")]
    public static extern bool SetProcessDPIAware();
}
"@
}
try {
    if (-not [DsDpiNative]::SetProcessDpiAwarenessContext([IntPtr](-4))) {
        try { [void][DsDpiNative]::SetProcessDpiAwareness(2) } catch { [void][DsDpiNative]::SetProcessDPIAware() }
    }
} catch {
    try { [void][DsDpiNative]::SetProcessDpiAwareness(2) } catch { try { [void][DsDpiNative]::SetProcessDPIAware() } catch {} }
}
"##;

pub const WIZARD_XAML: &str = r##"<Window
    xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
    Title="DS Note RS __APP_VERSION__ 安装向导"
    Width="540"
    SizeToContent="Height"
    ResizeMode="CanMinimize"
    WindowStartupLocation="CenterScreen"
    FontFamily="Microsoft YaHei UI, Segoe UI"
    FontSize="13"
    UseLayoutRounding="True"
    SnapsToDevicePixels="True"
    TextOptions.TextFormattingMode="Display"
    TextOptions.TextRenderingMode="ClearType"
    Background="#F4F6F9">
    <Window.Resources>
        <Style x:Key="PrimaryButtonStyle" TargetType="Button">
            <Setter Property="Background" Value="#0067C0"/>
            <Setter Property="Foreground" Value="#FFFFFF"/>
            <Setter Property="BorderBrush" Value="#005A9E"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="FontWeight" Value="SemiBold"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="Button">
                        <Border x:Name="Bd" Background="{TemplateBinding Background}" BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}" CornerRadius="5" Padding="{TemplateBinding Padding}">
                            <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsMouseOver" Value="True">
                                <Setter TargetName="Bd" Property="Background" Value="#005A9E"/>
                            </Trigger>
                            <Trigger Property="IsPressed" Value="True">
                                <Setter TargetName="Bd" Property="Background" Value="#004578"/>
                            </Trigger>
                            <Trigger Property="IsEnabled" Value="False">
                                <Setter TargetName="Bd" Property="Opacity" Value="0.6"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>
        <Style x:Key="SecondaryButtonStyle" TargetType="Button">
            <Setter Property="Background" Value="#F6F8FA"/>
            <Setter Property="Foreground" Value="#1A1F24"/>
            <Setter Property="BorderBrush" Value="#C8D1DC"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="Button">
                        <Border x:Name="Bd" Background="{TemplateBinding Background}" BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}" CornerRadius="5" Padding="{TemplateBinding Padding}">
                            <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsMouseOver" Value="True">
                                <Setter TargetName="Bd" Property="Background" Value="#EAEFF5"/>
                            </Trigger>
                            <Trigger Property="IsPressed" Value="True">
                                <Setter TargetName="Bd" Property="Background" Value="#DCE4EE"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>
        <Style x:Key="PathTextBoxStyle" TargetType="TextBox">
            <Setter Property="Background" Value="#FFFFFF"/>
            <Setter Property="Foreground" Value="#1A1F24"/>
            <Setter Property="BorderBrush" Value="#C8D1DC"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Padding" Value="10,0"/>
            <Setter Property="VerticalContentAlignment" Value="Center"/>
            <Style.Triggers>
                <Trigger Property="IsKeyboardFocused" Value="True">
                    <Setter Property="BorderBrush" Value="#0067C0"/>
                </Trigger>
            </Style.Triggers>
        </Style>
    </Window.Resources>
    <Border Margin="16,14,16,16" Padding="24,20,24,22" Background="#FFFFFF" BorderBrush="#DFE5EE" BorderThickness="1" CornerRadius="8">
        <Grid>
            <Grid.RowDefinitions>
                <RowDefinition Height="Auto"/>
                <RowDefinition Height="Auto"/>
                <RowDefinition Height="Auto"/>
                <RowDefinition Height="Auto"/>
                <RowDefinition Height="Auto"/>
            </Grid.RowDefinitions>
            <Grid Grid.Row="0">
                <Grid.ColumnDefinitions>
                    <ColumnDefinition Width="Auto"/>
                    <ColumnDefinition Width="*"/>
                </Grid.ColumnDefinitions>
                <Border x:Name="AppEmblem" Grid.Column="0" Width="42" Height="42" CornerRadius="8" Background="#0067C0" BorderBrush="#005A9E" BorderThickness="1" VerticalAlignment="Center" Margin="0,0,14,0">
                    <Viewbox Width="22" Height="22">
                        <Canvas Width="24" Height="24">
                            <Path Fill="#FFFFFF" Data="M6,3 L14.5,3 L20,8.5 L20,19 C20,20.1 19.1,21 18,21 L6,21 C4.9,21 4,20.1 4,19 L4,5 C4,3.9 4.9,3 6,3 Z"/>
                            <Path Fill="#BFE0FA" Data="M14.5,3 L14.5,8.5 L20,8.5 Z"/>
                            <Path Fill="#0067C0" Data="M7.5,11.5 L16.5,11.5 L16.5,13 L7.5,13 Z M7.5,15 L14,15 L14,16.5 L7.5,16.5 Z"/>
                        </Canvas>
                    </Viewbox>
                </Border>
                <StackPanel Grid.Column="1" VerticalAlignment="Center">
                    <TextBlock Text="DS Note RS __APP_VERSION__" FontSize="19" FontWeight="SemiBold" Foreground="#1A1F24"/>
                    <TextBlock Text="Synology Note Station 桌面客户端 (Safe Rust + GPUI)" FontSize="12.5" Foreground="#5F6976" Margin="0,3,0,0"/>
                </StackPanel>
            </Grid>
            <Border Grid.Row="1" Height="1" Background="#E5E9F0" Margin="0,16,0,16"/>
            <StackPanel Grid.Row="2">
                <TextBlock Text="安装目录:" Foreground="#1A1F24" FontWeight="SemiBold" Margin="0,0,0,7"/>
                <Grid>
                    <Grid.ColumnDefinitions>
                        <ColumnDefinition Width="*"/>
                        <ColumnDefinition Width="Auto"/>
                    </Grid.ColumnDefinitions>
                    <TextBox x:Name="TxtDir" Grid.Column="0" Style="{StaticResource PathTextBoxStyle}" Height="34" VerticalAlignment="Center"/>
                    <Button x:Name="BtnBrowse" Grid.Column="1" Style="{StaticResource SecondaryButtonStyle}" Content="浏览..." MinWidth="88" Height="34" Margin="8,0,0,0" Padding="12,0" VerticalAlignment="Center"/>
                </Grid>
                <TextBlock Text="独立安装，不修改现有 NoteStation 或 .note_data 数据。" FontSize="12" Foreground="#5F6976" Margin="0,6,0,14"/>
            </StackPanel>
            <Border Grid.Row="3" Background="#F8FAFC" BorderBrush="#E6ECF2" BorderThickness="1" CornerRadius="6" Padding="14,12" Margin="0,0,0,20">
                <StackPanel>
                    <CheckBox x:Name="CbDesktop" Content="创建桌面快捷方式" IsChecked="True" Margin="0,0,0,8" VerticalContentAlignment="Center" Foreground="#1A1F24"/>
                    <CheckBox x:Name="CbMenu" Content="创建开始菜单快捷方式" IsChecked="True" Margin="0,0,0,8" VerticalContentAlignment="Center" Foreground="#1A1F24"/>
                    <CheckBox x:Name="CbLaunch" Content="安装完成后启动 DS Note RS" IsChecked="True" VerticalContentAlignment="Center" Foreground="#1A1F24"/>
                </StackPanel>
            </Border>
            <StackPanel Grid.Row="4" Orientation="Horizontal" HorizontalAlignment="Right">
                <Button x:Name="BtnInstall" Style="{StaticResource PrimaryButtonStyle}" Content="安装" IsDefault="True" MinWidth="98" Height="34" Padding="18,0" Margin="0,0,10,0"/>
                <Button x:Name="BtnCancel" Style="{StaticResource SecondaryButtonStyle}" Content="取消" IsCancel="True" MinWidth="88" Height="34" Padding="14,0"/>
            </StackPanel>
        </Grid>
    </Border>
</Window>
"##;

const WIZARD_BODY_PS: &str = r##"Add-Type -AssemblyName PresentationFramework, PresentationCore, WindowsBase, System.Windows.Forms, System.Drawing
if (-not ('DsWin32Owner' -as [type])) {
    Add-Type -ReferencedAssemblies 'System.Windows.Forms' -TypeDefinition @"
using System;
using System.Windows.Forms;
public sealed class DsWin32Owner : IWin32Window {
    public IntPtr Handle { get; private set; }
    public DsWin32Owner(IntPtr handle) { Handle = handle; }
}
"@
}
$xaml = @'
__WIZARD_XAML__
'@
$sr = [System.IO.StringReader]::new($xaml)
$xr = [System.Xml.XmlReader]::Create($sr)
try {
    $win = [System.Windows.Markup.XamlReader]::Load($xr)
} finally {
    $xr.Dispose()
    $sr.Dispose()
}
$txtDir = $win.FindName('TxtDir')
$btnBrowse = $win.FindName('BtnBrowse')
$cbDesktop = $win.FindName('CbDesktop')
$cbMenu = $win.FindName('CbMenu')
$cbLaunch = $win.FindName('CbLaunch')
$btnInstall = $win.FindName('BtnInstall')
$btnCancel = $win.FindName('BtnCancel')

if ($env:DS_DEFAULT_DIR) { $txtDir.Text = $env:DS_DEFAULT_DIR }

try {
    if ($env:DS_SETUP_EXE -and (Test-Path -LiteralPath $env:DS_SETUP_EXE)) {
        $ico = [System.Drawing.Icon]::ExtractAssociatedIcon($env:DS_SETUP_EXE)
        if ($null -ne $ico) {
            try {
                $win.Icon = [System.Windows.Interop.Imaging]::CreateBitmapSourceFromHIcon(
                    $ico.Handle,
                    [System.Windows.Int32Rect]::Empty,
                    [System.Windows.Media.Imaging.BitmapSizeOptions]::FromEmptyOptions()
                )
            } finally {
                $ico.Dispose()
            }
        }
    }
} catch {}

$btnBrowse.Add_Click({
    [System.Windows.Forms.Application]::EnableVisualStyles()
    $dlg = New-Object System.Windows.Forms.FolderBrowserDialog
    $dlg.Description = '选择 DS Note RS 安装目录'
    if ($txtDir.Text.Trim()) { $dlg.SelectedPath = $txtDir.Text.Trim() }
    $hwnd = ([System.Windows.Interop.WindowInteropHelper]::new($win)).Handle
    $owner = [DsWin32Owner]::new($hwnd)
    if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
        $txtDir.Text = $dlg.SelectedPath
    }
    $dlg.Dispose()
})

$script:confirmed = $false
$btnInstall.Add_Click({
    $script:confirmed = $true
    $win.DialogResult = $true
    $win.Close()
})
$btnCancel.Add_Click({
    $script:confirmed = $false
    $win.DialogResult = $false
    $win.Close()
})

$null = $win.ShowDialog()
$res = [ordered]@{
    confirmed = [bool]$script:confirmed
    install_dir = $txtDir.Text.Trim()
    desktop_shortcut = ($cbDesktop.IsChecked -eq $true)
    start_menu_shortcut = ($cbMenu.IsChecked -eq $true)
    launch_after = ($cbLaunch.IsChecked -eq $true)
}
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
[Console]::Out.WriteLine("DS_WIZARD_JSON:" + ($res | ConvertTo-Json -Compress))
"##;

pub fn wizard_script() -> String {
    let xaml = WIZARD_XAML
        .trim_end()
        .replace("__APP_VERSION__", env!("CARGO_PKG_VERSION"));
    format!(
        "{DPI_INIT_PS}\n{}",
        WIZARD_BODY_PS.replace("__WIZARD_XAML__", &xaml)
    )
}

pub fn confirm_uninstall_script() -> String {
    let ver = env!("CARGO_PKG_VERSION");
    let body = format!(
        r##"$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName PresentationFramework
$msg = "确定要卸载 DS Note RS {ver} 吗？`n`n安装目录: $env:DS_INSTALL_DIR`n%LOCALAPPDATA%\ds-note-rs 中的个人笔记数据将保留。"
$r = [System.Windows.MessageBox]::Show($msg, 'DS Note RS {ver} 卸载', [System.Windows.MessageBoxButton]::YesNo, [System.Windows.MessageBoxImage]::Question)
if ($r -eq [System.Windows.MessageBoxResult]::Yes) {{ [Console]::Out.Write('YES') }} else {{ [Console]::Out.Write('NO') }}
exit 0
"##
    );
    format!("{DPI_INIT_PS}\n{body}")
}

pub fn show_message_script() -> String {
    format!(
        "{DPI_INIT_PS}\n{}",
        r##"Add-Type -AssemblyName PresentationFramework
$icon = if ($env:DS_MSG_ICON -eq 'Error') { [System.Windows.MessageBoxImage]::Error } else { [System.Windows.MessageBoxImage]::Information }
[void][System.Windows.MessageBox]::Show($env:DS_MSG_TEXT, $env:DS_MSG_TITLE, [System.Windows.MessageBoxButton]::OK, $icon)
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_dpi_before_ui(script: &str) {
        assert!(script.starts_with(DPI_INIT_PS));
        let dpi_idx = script
            .find("SetProcessDpiAwarenessContext")
            .expect("SetProcessDpiAwarenessContext present");
        let asm_idx = script
            .find("Add-Type -AssemblyName")
            .expect("Add-Type -AssemblyName present");
        assert!(dpi_idx < asm_idx, "DPI init must execute before loading UI assemblies");
    }

    #[test]
    fn dpi_init_runs_before_ui_assemblies_in_all_scripts() {
        assert_dpi_before_ui(&wizard_script());
        assert_dpi_before_ui(&confirm_uninstall_script());
        assert_dpi_before_ui(&show_message_script());
    }

    #[test]
    fn wizard_xaml_has_hidpi_attributes_and_named_controls() {
        for attr in [
            r#"Width="540""#,
            r#"SizeToContent="Height""#,
            r#"ResizeMode="CanMinimize""#,
            r#"WindowStartupLocation="CenterScreen""#,
            r#"FontFamily="Microsoft YaHei UI, Segoe UI""#,
            r#"FontSize="13""#,
            r#"UseLayoutRounding="True""#,
            r#"SnapsToDevicePixels="True""#,
            r#"TextOptions.TextFormattingMode="Display""#,
            r#"TextOptions.TextRenderingMode="ClearType""#,
            r##"Background="#FFFFFF""##,
            r##"Value="#0067C0""##,
            r##"Value="#005A9E""##,
            r#"CornerRadius="8""#,
            r#"CornerRadius="5""#,
            r#"IsMouseOver"#,
            r#"IsPressed"#,
            r#"IsDefault="True""#,
            r#"IsCancel="True""#,
        ] {
            assert!(WIZARD_XAML.contains(attr), "missing XAML attribute: {attr}");
        }

        for name in [
            "AppEmblem",
            "TxtDir",
            "BtnBrowse",
            "CbDesktop",
            "CbMenu",
            "CbLaunch",
            "BtnInstall",
            "BtnCancel",
        ] {
            let marker = format!(r#"x:Name="{name}""#);
            assert!(WIZARD_XAML.contains(&marker), "missing control: {marker}");
        }
    }

    #[test]
    fn scripts_use_wpf_and_dpi_aware_apis() {
        assert!(DPI_INIT_PS.contains("SetProcessDpiAwarenessContext"));
        assert!(DPI_INIT_PS.contains("SetProcessDpiAwareness"));
        assert!(DPI_INIT_PS.contains("SetProcessDPIAware"));

        let wiz = wizard_script();
        assert!(wiz.contains("PresentationFramework"));
        assert!(wiz.contains("PresentationCore"));
        assert!(wiz.contains("WindowsBase"));
        assert!(wiz.contains("[System.Windows.Markup.XamlReader]::Load"));
        assert!(wiz.contains("ExtractAssociatedIcon"));
        assert!(wiz.contains("CreateBitmapSourceFromHIcon"));
        assert!(wiz.contains("EnableVisualStyles"));
        assert!(wiz.contains("FolderBrowserDialog"));
        assert!(wiz.contains("IWin32Window"));
        assert!(wiz.contains("WindowInteropHelper"));
        assert!(wiz.contains("ShowDialog($owner)"));

        let uninst = confirm_uninstall_script();
        assert!(uninst.contains("PresentationFramework"));
        assert!(uninst.contains("[System.Windows.MessageBox]::Show"));
        assert!(uninst.contains("[Console]::Out.Write('YES')"));
        assert!(uninst.contains("[Console]::Out.Write('NO')"));

        let msg = show_message_script();
        assert!(msg.contains("PresentationFramework"));
        assert!(msg.contains("[System.Windows.MessageBox]::Show"));
    }
}
