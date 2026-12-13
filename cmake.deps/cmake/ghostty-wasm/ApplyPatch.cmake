find_package(Git REQUIRED)

# Apply from the extracted source tree without using the enclosing Rustvim repository.
get_filename_component(source_parent "${SOURCE_DIR}" DIRECTORY)
set(ENV{GIT_CEILING_DIRECTORIES} "${source_parent}")

# The patch step can rerun against an existing source tree.
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check "${PATCH_FILE}"
  WORKING_DIRECTORY "${SOURCE_DIR}" RESULT_VARIABLE reverse_result ERROR_QUIET)
if(NOT reverse_result EQUAL 0)
  execute_process(COMMAND "${GIT_EXECUTABLE}" apply "${PATCH_FILE}"
    WORKING_DIRECTORY "${SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
endif()
