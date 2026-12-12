#ifdef TestKey
  #define PathKey TestKey + "\Environment"
  #define StateKey TestKey + "\State"
  #define SetupId "Hue.Toolchain.Test." + TestId
  #define Description "Hue isolated test: " + TestId
#else
  #define PathKey "Environment"
  #define StateKey "Software\Hue\Installer"
  #define SetupId "Hue.Toolchain"
  #define Description "Hue Windows x64 Setup"
#endif

[Setup]
AppId={#SetupId}
AppName=Hue
AppVersion={#HueVersion}
AppPublisher=Hue
VersionInfoDescription={#Description}
DefaultDirName={localappdata}\Programs\Hue
DisableDirPage=yes
CreateAppDir=yes
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\hue.exe
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
MinVersion=10.0
#ifndef TestKey
ChangesEnvironment=yes
#endif
CloseApplications=no
OutputBaseFilename=hue-windows-x64-setup
Compression=lzma2/normal
SolidCompression=yes

[Files]
Source: "{#PayloadDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Messages]
FinishedLabel=Hue is installed and added to your user PATH. Open a new terminal to use the hue command.

[Code]
const
  EnvKey = '{#PathKey}';
  OwnerKey = '{#StateKey}';

function CanonicalEntry(Entry: String): String;
begin
  Entry := Trim(Entry);
  if Length(Entry) >= 2 then
    if (Entry[1] = '"') and (Entry[Length(Entry)] = '"') then
      Entry := Copy(Entry, 2, Length(Entry) - 2);
  StringChangeEx(Entry, '/', '\', True);
  Result := RemoveBackslashUnlessRoot(Entry);
end;

function FindEntry(const Path, Entry: String; Exact: Boolean; var Start, Count: Integer): Boolean;
var
  Separator: Integer;
  Token: String;
begin
  Start := 1;
  Result := False;
  while Start <= Length(Path) do begin
    Token := Copy(Path, Start, Length(Path));
    Separator := Pos(';', Token);
    if Separator > 0 then
      Token := Copy(Token, 1, Separator - 1);
    Count := Length(Token);
    if Exact then
      Result := Token = Entry
    else
      Result := CompareText(CanonicalEntry(Token), CanonicalEntry(Entry)) = 0;
    if Result or (Separator = 0) then
      Exit;
    Start := Start + Separator;
  end;
end;

procedure ClearOwnership;
begin
  RegDeleteValue(HKCU, OwnerKey, 'PathEntry');
  RegDeleteValue(HKCU, OwnerKey, 'PathWasMissing');
  RegDeleteKeyIfEmpty(HKCU, OwnerKey);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  AppDir, Owner: String;
begin
  Result := '';
  AppDir := ExpandConstant('{app}');
  if Pos(';', AppDir) <> 0 then
    Result := 'Choose a Hue install path without a semicolon.'
  else if RegQueryStringValue(HKCU, OwnerKey, 'PathEntry', Owner) and
    (CompareText(CanonicalEntry(Owner), CanonicalEntry(AppDir)) <> 0) then
    Result := 'Uninstall the previous copy of Hue before installing to another location.';
end;

procedure AddToUserPath;
var
  AppDir, Path, Owner: String;
  HadPath, HadOwner: Boolean;
  Start, Count: Integer;
  Missing: Cardinal;
begin
  AppDir := ExpandConstant('{app}');
  HadPath := RegValueExists(HKCU, EnvKey, 'Path');
  Path := '';
  if HadPath and not RegQueryStringValue(HKCU, EnvKey, 'Path', Path) then
    RaiseException('Hue could not read your user PATH.');
  if FindEntry(Path, AppDir, False, Start, Count) then
    Exit;

  HadOwner := RegQueryStringValue(HKCU, OwnerKey, 'PathEntry', Owner);
  if not HadOwner then begin
    Missing := 0;
    if not HadPath then
      Missing := 1;
    if not RegWriteDWordValue(HKCU, OwnerKey, 'PathWasMissing', Missing) or
      not RegWriteStringValue(HKCU, OwnerKey, 'PathEntry', AppDir) then begin
      ClearOwnership;
      RaiseException('Hue could not record the PATH entry it owns.');
    end;
  end;
  if Path <> '' then
    Path := Path + ';';
  if not RegWriteStringValue(HKCU, EnvKey, 'Path', Path + AppDir) then begin
    if not HadOwner then
      ClearOwnership;
    RaiseException('Hue could not update your user PATH.');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    AddToUserPath;
end;

procedure RemoveFromUserPath;
var
  Entry, Path: String;
  Start, Count: Integer;
  Missing: Cardinal;
  Updated: Boolean;
begin
  if not RegQueryStringValue(HKCU, OwnerKey, 'PathEntry', Entry) then
    Exit;
  if CompareText(CanonicalEntry(Entry), CanonicalEntry(ExpandConstant('{app}'))) <> 0 then
    Exit;
  if RegValueExists(HKCU, EnvKey, 'Path') then begin
    if not RegQueryStringValue(HKCU, EnvKey, 'Path', Path) then
      RaiseException('Hue could not read your user PATH.');
    if FindEntry(Path, Entry, True, Start, Count) then begin
      if Start > 1 then begin
        Start := Start - 1;
        Count := Count + 1;
      end else if Count < Length(Path) then
        Count := Count + 1;
      Delete(Path, Start, Count);
      Missing := 0;
      RegQueryDWordValue(HKCU, OwnerKey, 'PathWasMissing', Missing);
      if (Path = '') and (Missing = 1) then
        Updated := RegDeleteValue(HKCU, EnvKey, 'Path')
      else
        Updated := RegWriteStringValue(HKCU, EnvKey, 'Path', Path);
      if not Updated then
        RaiseException('Hue could not remove its entry from your user PATH.');
    end;
  end;
  ClearOwnership;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RemoveFromUserPath;
end;
