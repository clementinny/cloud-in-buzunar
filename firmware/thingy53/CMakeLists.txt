cmake_minimum_required(VERSION 3.20.0)

find_package(Zephyr REQUIRED HINTS $ENV{ZEPHYR_BASE})
project(cloud_thingy53)

set(BME68X ${CMAKE_CURRENT_LIST_DIR}/../modules/lib/bme68x-sensor-api)

target_sources(app PRIVATE
  src/main.c
  src/air.c
  src/battery.c
  src/console.c
  src/crash.c
  src/crash_note.c
  src/detect.c
  src/events.c
  src/hearing.c
  src/light.c
  src/link.c
  src/microphone.c
  src/motion.c
  src/reading.c
  src/shake.c
  src/sound.c
  src/spectrum.c
  src/window.c
  ${BME68X}/bme68x.c
)
target_include_directories(app PRIVATE ${BME68X})
target_compile_definitions(app PRIVATE BME68X_DO_NOT_USE_FPU)
# The analysis of the sound runs all the time, so here speed matters more than size.
set_source_files_properties(src/hearing.c src/sound.c src/spectrum.c PROPERTIES COMPILE_OPTIONS -O2)
