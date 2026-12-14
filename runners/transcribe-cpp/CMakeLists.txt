cmake_minimum_required(VERSION 3.20)
# The M1 runs an older macOS than the build Mac. Set before project().
set(CMAKE_OSX_DEPLOYMENT_TARGET "14.0" CACHE STRING "Oldest macOS that runs the binary")
project(cohere_runner CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

include(FetchContent)

# transcribe.cpp v0.6.0 = commit fcdf11c. Static libs, Metal on, no extras.
set(TRANSCRIBE_BUILD_SHARED OFF CACHE BOOL "" FORCE)
set(TRANSCRIBE_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(TRANSCRIBE_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(TRANSCRIBE_BUILD_TOOLS OFF CACHE BOOL "" FORCE)
set(TRANSCRIBE_METAL ON CACHE BOOL "" FORCE)
FetchContent_Declare(transcribe
  GIT_REPOSITORY https://github.com/handy-computer/transcribe.cpp.git
  GIT_TAG v0.6.0
  GIT_SHALLOW TRUE)

FetchContent_Declare(json
  URL https://github.com/nlohmann/json/releases/download/v3.11.3/json.tar.xz)

FetchContent_MakeAvailable(transcribe json)

# transcribe.cpp uses CMAKE_SOURCE_DIR for its include path. Add the real one.
target_include_directories(transcribe PUBLIC ${transcribe_SOURCE_DIR}/include)

add_executable(cohere-runner main.cpp)
target_link_libraries(cohere-runner PRIVATE transcribe nlohmann_json::nlohmann_json)
