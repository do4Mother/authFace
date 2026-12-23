cmake_minimum_required(VERSION 3.22)
project(kcm_authface LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(ECM 6.0 REQUIRED NO_MODULE)
set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
include(KDEInstallDirs)
include(KDECMakeSettings)
include(KDECompilerSettings NO_POLICY_SCOPE)

find_package(Qt6 6.10 REQUIRED COMPONENTS Core Gui Quick Qml)
find_package(KF6 6.0 REQUIRED COMPONENTS CoreAddons KCMUtils)

# Where deploy-kde.sh puts the program that runs as root. The polkit rules name it too.
set(FACE_SETUP "/usr/local/libexec/face-setup")

add_library(authface_page STATIC src/setup.cpp src/camerapicture.cpp)
target_include_directories(authface_page PUBLIC src)
target_link_libraries(authface_page PUBLIC Qt6::Quick)
set_target_properties(authface_page PROPERTIES POSITION_INDEPENDENT_CODE ON)

kcmutils_add_qml_kcm(kcm_authface SOURCES src/kcm.cpp)
target_compile_definitions(kcm_authface PRIVATE FACE_SETUP="${FACE_SETUP}")
target_link_libraries(kcm_authface PRIVATE authface_page KF6::CoreAddons KF6::KCMUtilsQuick)

if(BUILD_TESTING)
    find_package(Qt6 REQUIRED COMPONENTS Test QuickTest)
    add_executable(setup_test tests/setup_test.cpp)
    target_link_libraries(setup_test PRIVATE authface_page Qt6::Test)
    target_compile_definitions(setup_test PRIVATE PRETEND="${CMAKE_CURRENT_SOURCE_DIR}/tests/pretend-setup.sh")
    add_test(NAME setup COMMAND setup_test)

    add_executable(page_test tests/page_test.cpp)
    target_link_libraries(page_test PRIVATE authface_page Qt6::QuickTest)
    target_compile_definitions(page_test PRIVATE QUICK_TEST_SOURCE_DIR="${CMAKE_CURRENT_SOURCE_DIR}/tests")
    foreach(part registering page)
        add_test(NAME ${part} COMMAND page_test -input ${CMAKE_CURRENT_SOURCE_DIR}/tests/tst_${part}.qml)
        set_tests_properties(${part} PROPERTIES ENVIRONMENT "QT_QUICK_CONTROLS_STYLE=org.kde.desktop")
    endforeach()
    set_tests_properties(setup registering page PROPERTIES TIMEOUT 100)
endif()
