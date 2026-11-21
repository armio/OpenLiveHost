# Fonts

The interface is set in DM Sans (text) and DM Mono (figures), both under the
SIL Open Font License 1.1: see `OFL-DMSans.txt` and `OFL-DMMono.txt`.

- `DMMono-Regular.ttf`, `DMMono-Medium.ttf` are the files published at
  <https://github.com/google/fonts/tree/main/ofl/dmmono>, unchanged.
- `DMSans-Regular.ttf`, `DMSans-Medium.ttf`, `DMSans-SemiBold.ttf` are static
  instances of the variable font published at
  <https://github.com/google/fonts/tree/main/ofl/dmsans>, cut at weights 400,
  500 and 600 and optical size 14 with fontTools:

  ```python
  from fontTools.ttLib import TTFont
  from fontTools.varLib import instancer

  for name, weight in [("Regular", 400), ("Medium", 500), ("SemiBold", 600)]:
      font = TTFont("DMSans[opsz,wght].ttf")
      instancer.instantiateVariableFont(font, {"wght": weight, "opsz": 14}).save(
          f"DMSans-{name}.ttf"
      )
  ```

They are compiled into the application (`ui/theme.rs`), so nothing needs to be
installed on the machine that runs it.
