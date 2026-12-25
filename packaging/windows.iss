; ISCC /DVersion=0.1.0 packaging\windows.iss
; Der gemeinsame Teil liegt in https://github.com/DcBexter/rust-bausteine, hier steht nur, was Mein Tool eigen ist.
; Auf dem eigenen Rechner vorher: git clone https://github.com/DcBexter/rust-bausteine .gemeinsam
#define Id "00000000-0000-0000-0000-000000000000"
#define Name "Mein Tool"
#define Datei "Mein-Tool"
#define Programm "mein-tool"
#define Repo "mein-tool"

#include "..\.gemeinsam\installer\basis.iss"
