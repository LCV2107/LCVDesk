# IGPDesk

Antes LCVDesk. El programa instalado, su carpeta, su ejecutable y su carpeta de datos se llaman IGPDesk;
el código interno (paquete `lcvdesk`, crates `lcv-*`) y el repositorio conservan el nombre anterior.

Escritorio remoto para PCs Windows de una misma red local (LAN). Sin servidores externos, sin relay.
Uso interno de la oficina. Licencia: [AGPL-3.0](LICENSE).

Objetivo: latencia mínima (15–30 ms extremo a extremo en LAN gigabit).

## Documentación

| Documento | Contenido |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Diseño (Fase 3): componentes, protocolo, latencia, carpetas, dependencias |
| [docs/research/01-anydesk.md](docs/research/01-anydesk.md) | Fase 1: comportamiento de AnyDesk y evidencia |
| [docs/research/02-rustdesk.md](docs/research/02-rustdesk.md) | Fase 2: módulos de RustDesk, qué se reutiliza y qué sobra |
| [docs/research/03-licencia.md](docs/research/03-licencia.md) | Decisión de licencia (AGPL-3.0, uso interno) |
| [docs/RELEASING.md](docs/RELEASING.md) | Publicar versiones por GitHub y actualización automática |
| [reference/README.md](reference/README.md) | Código de referencia (RustDesk, hwcodec) con commits fijados |
| [THIRD_PARTY.md](THIRD_PARTY.md) | Atribuciones |

## Estado

| Fase | Estado |
|---|---|
| 1. Análisis de AnyDesk | Completada |
| 2. Estudio de RustDesk | Completada |
| 3. Diseño | Completada |
| 4.1 Captura y video | Implementada — en pruebas ([docs/TESTING.md](docs/TESTING.md)) |
| 4.1+ Varias pantallas, varias subredes, UAC en remoto | Implementada — en pruebas |
| 4.2 Mouse y teclado | Implementada — en pruebas |
| 4.3 Descubrimiento | Pendiente |
| 4.4 Cifrado y aceptación | Pendiente |
| 4.5 Portapapeles y archivos | Portapapeles de texto e imágenes en los dos sentidos (protocolo v6, botón 📋) — en pruebas, sin publicar (0.5.0-beta.2); archivos pendiente |
| Actualización por GitHub (updater) | Implementada — requiere fijar el repositorio |
| Complemento IGP_Soft (manejar las pantallas del remoto desde IGP_Soft) | Implementado (0.4.0-beta.1) — en pruebas ([docs/IGP_SOFT.md](docs/IGP_SOFT.md)) |
| Pantallas grandes (2K, 4K, panorámicas): vista ajustada, al ancho o a tamaño real con zoom; puntero aparte del vídeo, siempre a tamaño real (protocolo v5) | Implementado (0.4.0-beta.4) — en pruebas |
| Nombre visible IGPDesk: ventana, bandeja, instalador, carpeta, ejecutable y datos (se copian desde LCVDesk) | Publicado (0.4.0) |
| Arranque con Windows en la bandeja (Ajustes → Inicio, activado por defecto); sonido del remoto apagado por defecto en el equipo que controla | Implementado — en pruebas, sin publicar (0.5.0) |

## Requisitos de compilación

- Rust estable, toolchain `x86_64-pc-windows-msvc`.
- Visual Studio 2022 con "Desarrollo para escritorio con C++" y **Windows 11 SDK**.
- WiX Toolset 5 para el MSI: `dotnet tool install --global wix --version 5.0.2` y
  `wix extension add -g WixToolset.Firewall.wixext/5.0.2`.

## Compilar y generar el instalador

```powershell
cargo run -p lcvdesk            # ejecutar en modo desarrollo
cargo test                      # pruebas
.\tools\build-msi.ps1           # release + dist\IGPDesk-<versión>-x64.msi
```

## Estructura

```
docs/         diseño e investigación
reference/    código externo de referencia (no versionado; ver reference/README.md)
tools/        scripts (análisis, referencias, MSI, firewall)
crates/       bibliotecas: lcv-proto (protocolo), lcv-capture (DXGI/GDI multi-monitor),
              lcv-codec (H.264), lcv-input (ratón/teclado con SendInput)
app/lcvdesk/  ejecutable: host, visor, interfaz, mapa de teclado, casilla de UAC
installer/    definición del MSI (WiX)
```
